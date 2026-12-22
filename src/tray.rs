use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::ffi::c_void;
use std::mem::size_of;
use std::os::windows::ffi::OsStrExt;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicIsize, AtomicU32, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::Instant;

use windows::core::{w, PCWSTR, PWSTR};
use windows::Win32::Foundation::{BOOL, CloseHandle, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Direct2D::Common::{
    D2D1_ALPHA_MODE_PREMULTIPLIED, D2D1_PIXEL_FORMAT, D2D_RECT_F, D2D_SIZE_U,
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
use windows::Win32::Graphics::Dwm::{DwmGetWindowAttribute, DWMWA_CLOAKED};
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;
use windows::Win32::Graphics::Gdi::{InvalidateRect, UpdateWindow, ValidateRect};
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoUninitialize, CLSCTX_INPROC_SERVER,
    COINIT_APARTMENTTHREADED,
};
use windows::Win32::System::DataExchange::COPYDATASTRUCT;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::ProcessStatus::EnumProcesses;
use windows::Win32::System::Registry::{
    RegCloseKey, RegEnumKeyExW, RegOpenKeyExW, RegQueryValueExW, HKEY, HKEY_CURRENT_USER, KEY_READ,
};
use windows::Win32::System::Threading::{
    AttachThreadInput, GetCurrentThreadId, OpenProcess, QueryFullProcessImageNameW,
    TerminateProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_TERMINATE,
};
use windows::Win32::UI::Accessibility::{
    CUIAutomation, IUIAutomation, TreeScope_Descendants, UIA_ButtonControlTypeId,
};
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, ReleaseCapture, SendInput, SetCapture, TrackMouseEvent, INPUT, INPUT_0,
    INPUT_MOUSE, MOUSEEVENTF_RIGHTDOWN, MOUSEEVENTF_RIGHTUP, MOUSEINPUT, TME_LEAVE,
    TRACKMOUSEEVENT, VK_ESCAPE, VK_SHIFT,
};
use windows::Win32::UI::Shell::ShellExecuteW;
use windows::Win32::UI::WindowsAndMessaging::{
    AllowSetForegroundWindow, AppendMenuW, ChangeWindowMessageFilterEx, CreatePopupMenu,
    CreateWindowExW, DefWindowProcW, DestroyMenu, DestroyWindow, EnumWindows, FindWindowExW,
    FindWindowW, GetCursorPos, GetForegroundWindow, GetWindow, GetWindowLongPtrW, GetWindowRect,
    GetWindowThreadProcessId, IsIconic, IsWindow, IsWindowVisible, KillTimer, LoadCursorW,
    PostMessageW, RegisterClassExW, RegisterWindowMessageW, SendMessageTimeoutW, SendNotifyMessageW,
    SetCursorPos, SetForegroundWindow, SetTimer, SetWindowPos, ShowWindow, TrackPopupMenu,
    UnregisterClassW, ASFW_ANY, CS_HREDRAW, CS_VREDRAW, GWL_EXSTYLE, GW_OWNER, HWND_BROADCAST,
    HWND_TOPMOST, IDC_ARROW, MF_SEPARATOR, MF_STRING, MSGFLT_ALLOW, SMTO_ABORTIFHUNG, SMTO_NORMAL,
    SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SWP_SHOWWINDOW, SW_HIDE, SW_RESTORE, SW_SHOW,
    TPM_BOTTOMALIGN, TPM_LEFTALIGN, TPM_NONOTIFY, TPM_RETURNCMD, WA_INACTIVE, WM_ACTIVATE,
    WM_CAPTURECHANGED, WM_CLOSE, WM_COMMAND, WM_CONTEXTMENU, WM_COPYDATA, WM_ERASEBKGND,
    WM_KEYDOWN, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEMOVE, WM_NCACTIVATE, WM_NULL, WM_PAINT,
    WM_RBUTTONDOWN, WM_RBUTTONUP, WM_SYSCOMMAND, WM_TIMER, WNDCLASSEXW, WS_EX_NOACTIVATE,
    WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP,
};

use crate::anim;
use crate::backdrop;
use crate::config::{AccentPreset, BackdropMaterial, BarMode, Config};
use crate::icons::{extract_icon_from_path, IconRgba};
use crate::taskbar_native;
use crate::theme::{palette, rgba};
use crate::tooltip;

const WM_MOUSELEAVE: u32 = 0x02A3;
const WM_DPICHANGED: u32 = 0x02E0;
const WM_TRAY_READY: u32 = 0x8000 + 78;
const NIN_SELECT: u32 = 0x0400; // WM_USER + 0

static CACHED_TRAY_ENTRIES: Mutex<Vec<TrayEntry>> = Mutex::new(Vec::new());
static PENDING_TRAY_ENTRIES: Mutex<Option<Vec<TrayEntry>>> = Mutex::new(None);
static TRAY_SCAN_IN_FLIGHT: AtomicBool = AtomicBool::new(false);
static TRAY_PREWARM_IN_FLIGHT: AtomicBool = AtomicBool::new(false);
const TIMER_TRAY_ANIM: usize = 11;
const TIMER_PROXY_SYNC: usize = 21;
const TRAY_COLS: usize = 4;
const CELL_SZ: f32 = 34.0;
const PAD: f32 = 6.0;
const DRAG_THRESHOLD_DIP: f32 = 5.0;

// Windows Shell_NotifyIconW / Shell_NotifyIconGetRect WM_COPYDATA wire protocol
const SHELLTRAY_MAGIC: u32 = 0x3475_3423;
const SHELLTRAY_DWDATA_NOTIFY: usize = 1;
const SHELLTRAY_DWDATA_RECT: usize = 3;

const NIM_ADD: u32 = 0;
const NIM_MODIFY: u32 = 1;
const NIM_DELETE: u32 = 2;
const NIM_SETVERSION: u32 = 4;

const NIF_MESSAGE: u32 = 0x0000_0001;
const NIF_TIP: u32 = 0x0000_0004;
const NIF_STATE: u32 = 0x0000_0008;
const NIF_INFO: u32 = 0x0000_0010;
const NIF_GUID: u32 = 0x0000_0020;
const NIS_HIDDEN: u32 = 0x0000_0001;

// Empirically verified against Windows 11 shell32!Shell_NotifyIconGetRect:
// dwMessage 1 queries (left, top); dwMessage 2 queries (width, height).
const RECT_QUERY_POS: u32 = 1;
const RECT_QUERY_SIZE: u32 = 2;

const ID_TRAY_OPEN: usize = 1001;
const ID_TRAY_OPEN_FOLDER: usize = 1002;
const ID_TRAY_MOVE_FIRST: usize = 1003;
const ID_TRAY_MOVE_LAST: usize = 1004;
const ID_TRAY_RESET_ORDER: usize = 1005;
const ID_TRAY_CLOSE_WIN: usize = 1006;
const ID_TRAY_KILL_PROC: usize = 1007;
const ID_TRAY_TOGGLE_PIN_BAR: usize = 1009;

#[derive(Clone)]
pub struct TrayEntry {
    pub name: String,
    pub exe_path: String,
    pub pid: u32,
    pub native_hwnd: isize,
    pub native_uid: u32,
}

#[derive(Clone, Debug)]
struct NativeTrayIcon {
    target_hwnd: isize,
    uid: u32,
    callback_msg: u32,
    version: u32,
    guid: Option<[u8; 16]>,
    pid: u32,
    exe_path: String,
    tip: String,
    hidden: bool,
}

#[derive(Clone)]
struct RecentClickAnchor {
    target_hwnd: isize,
    uid: u32,
    guid: Option<[u8; 16]>,
    rect: RECT,
    at: Instant,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct ParsedShellTrayData {
    nim_msg: u32,
    target_hwnd: isize,
    uid: u32,
    flags: u32,
    callback_msg: u32,
    tip: Option<String>,
    hidden_update: Option<bool>,
    timeout_or_version: Option<u32>,
    guid: Option<[u8; 16]>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct ParsedRectQuery {
    query_type: u32,
    target_hwnd: isize,
    uid: u32,
    guid: Option<[u8; 16]>,
}

static PROXY_TRAY_HWND: AtomicIsize = AtomicIsize::new(0);
static PROXY_MAIN_HWND: AtomicIsize = AtomicIsize::new(0);
static PROXY_REFRESH_MSG: AtomicU32 = AtomicU32::new(0);
static TASKBAR_CREATED_MSG: AtomicU32 = AtomicU32::new(0);
static BROADCASTING_TC: AtomicBool = AtomicBool::new(false);

fn native_icons_store() -> &'static Mutex<Vec<NativeTrayIcon>> {
    static ICONS: OnceLock<Mutex<Vec<NativeTrayIcon>>> = OnceLock::new();
    ICONS.get_or_init(|| Mutex::new(Vec::new()))
}

/// Tracks executables that explicitly removed their live icon via `NIM_DELETE` so the
/// historical `NotifyIconSettings` registry fallback never resurrects phantom icons.
fn deleted_tray_exes() -> &'static Mutex<HashSet<String>> {
    static DELETED: OnceLock<Mutex<HashSet<String>>> = OnceLock::new();
    DELETED.get_or_init(|| Mutex::new(HashSet::new()))
}

fn recent_click_anchor() -> &'static Mutex<Option<RecentClickAnchor>> {
    static ANCHOR: OnceLock<Mutex<Option<RecentClickAnchor>>> = OnceLock::new();
    ANCHOR.get_or_init(|| Mutex::new(None))
}

fn cached_tray_icons() -> &'static Mutex<HashMap<String, Option<IconRgba>>> {
    static ICONS: OnceLock<Mutex<HashMap<String, Option<IconRgba>>>> = OnceLock::new();
    ICONS.get_or_init(|| Mutex::new(HashMap::new()))
}

fn get_cached_tray_icon(exe_path: &str) -> Option<Option<IconRgba>> {
    if exe_path.is_empty() {
        return None;
    }
    let key = exe_path.to_lowercase();
    cached_tray_icons()
        .lock()
        .ok()
        .and_then(|g| g.get(&key).cloned())
}

fn store_cached_tray_icon(exe_path: &str, icon: Option<IconRgba>) {
    if exe_path.is_empty() {
        return;
    }
    let key = exe_path.to_lowercase();
    if let Ok(mut g) = cached_tray_icons().lock() {
        g.insert(key, icon);
    }
}

fn cache_tray_icons_for_entries(entries: &[TrayEntry]) {
    for entry in entries {
        if entry.exe_path.is_empty() {
            continue;
        }
        let key = entry.exe_path.to_lowercase();
        let already = cached_tray_icons()
            .lock()
            .map(|g| g.contains_key(&key))
            .unwrap_or(false);
        if already {
            continue;
        }
        let icon = extract_icon_from_path(&entry.exe_path);
        store_cached_tray_icon(&entry.exe_path, icon);
    }
}

#[inline]
fn read_u32_le(bytes: &[u8], off: usize) -> u32 {
    u32::from_le_bytes([bytes[off], bytes[off + 1], bytes[off + 2], bytes[off + 3]])
}

#[inline]
fn read_i32_le(bytes: &[u8], off: usize) -> i32 {
    i32::from_le_bytes([bytes[off], bytes[off + 1], bytes[off + 2], bytes[off + 3]])
}

fn read_utf16_z(bytes: &[u8]) -> String {
    let mut units = Vec::with_capacity(bytes.len() / 2);
    for &chunk in bytes.as_chunks::<2>().0 {
        let u = u16::from_le_bytes(chunk);
        if u == 0 {
            break;
        }
        units.push(u);
    }
    String::from_utf16_lossy(&units)
}

/// Parses Windows' canonical 32-bit `SHELLTRAYDATA` (`dwData == 1`) wire packet sent by `shell32!Shell_NotifyIconW`.
fn parse_shell_tray_data(bytes: &[u8]) -> Option<ParsedShellTrayData> {
    if bytes.len() < 32 {
        return None;
    }
    if read_u32_le(bytes, 0) != SHELLTRAY_MAGIC {
        return None;
    }
    let nim_msg = read_u32_le(bytes, 4);
    let cb_size = read_u32_le(bytes, 8);
    // Win64 sign-extends 32-bit wire HWNDs via LongToHandle semantics
    let target_hwnd = read_i32_le(bytes, 12) as isize;
    let uid = read_u32_le(bytes, 16);
    let flags = read_u32_le(bytes, 20);
    let callback_msg = read_u32_le(bytes, 24);

    let nid_end = 8usize.saturating_add(cb_size as usize).min(bytes.len());

    let tip = if (flags & NIF_TIP) != 0 && nid_end >= 160 {
        let tip_end = 288usize.min(nid_end);
        Some(read_utf16_z(&bytes[32..tip_end]))
    } else {
        None
    };

    let hidden_update = if (flags & NIF_STATE) != 0 && nid_end >= 296 {
        let state = read_u32_le(bytes, 288);
        let mask = read_u32_le(bytes, 292);
        if (mask & NIS_HIDDEN) != 0 {
            Some((state & NIS_HIDDEN) != 0)
        } else {
            None
        }
    } else {
        None
    };

    let timeout_or_version = if nid_end >= 812 {
        Some(read_u32_le(bytes, 808))
    } else {
        None
    };

    let guid = if (flags & NIF_GUID) != 0 && nid_end >= 960 {
        let mut g = [0u8; 16];
        g.copy_from_slice(&bytes[944..960]);
        if g.iter().any(|&b| b != 0) {
            Some(g)
        } else {
            None
        }
    } else {
        None
    };

    Some(ParsedShellTrayData {
        nim_msg,
        target_hwnd,
        uid,
        flags,
        callback_msg,
        tip,
        hidden_update,
        timeout_or_version,
        guid,
    })
}

/// Parses `Shell_NotifyIconGetRect` (`dwData == 3`) `WM_COPYDATA` queries.
fn parse_rect_query(bytes: &[u8]) -> Option<ParsedRectQuery> {
    if bytes.len() < 40 || read_u32_le(bytes, 0) != SHELLTRAY_MAGIC {
        return None;
    }
    let query_type = read_u32_le(bytes, 4);
    let target_hwnd = read_i32_le(bytes, 16) as isize;
    let uid = read_u32_le(bytes, 20);
    let mut g = [0u8; 16];
    g.copy_from_slice(&bytes[24..40]);
    let guid = if g.iter().any(|&b| b != 0) {
        Some(g)
    } else {
        None
    };
    Some(ParsedRectQuery {
        query_type,
        target_hwnd,
        uid,
        guid,
    })
}

#[inline]
fn pack_i16_pair(lo: i32, hi: i32) -> usize {
    let lo16 = (lo.clamp(i16::MIN as i32, i16::MAX as i32) as i16 as u16) as usize;
    let hi16 = (hi.clamp(i16::MIN as i32, i16::MAX as i32) as i16 as u16) as usize;
    lo16 | (hi16 << 16)
}

fn pack_rect_lresult(query_type: u32, rc: RECT) -> Option<LRESULT> {
    match query_type {
        RECT_QUERY_POS => Some(LRESULT(pack_i16_pair(rc.left, rc.top) as isize)),
        RECT_QUERY_SIZE => Some(LRESULT(pack_i16_pair(
            (rc.right - rc.left).max(1),
            (rc.bottom - rc.top).max(1),
        ) as isize)),
        _ => None,
    }
}

/// Builds the authentic Windows Explorer right-click callback message sequence for a tray icon.
fn build_tray_rclick_messages(
    uid: u32,
    version: u32,
    cursor_x: i32,
    cursor_y: i32,
) -> Vec<(WPARAM, LPARAM)> {
    if version >= 4 {
        let wp = WPARAM(pack_i16_pair(cursor_x, cursor_y));
        let pack_lp = |ev: u32| -> LPARAM {
            let lo = (ev & 0xFFFF) as isize;
            let hi = ((uid & 0xFFFF) as isize) << 16;
            LPARAM(lo | hi)
        };
        vec![
            (wp, pack_lp(WM_RBUTTONDOWN)),
            (wp, pack_lp(WM_RBUTTONUP)),
            (wp, pack_lp(WM_CONTEXTMENU)),
        ]
    } else if version == 3 {
        let wp = WPARAM(uid as usize);
        vec![
            (wp, LPARAM(WM_RBUTTONDOWN as isize)),
            (wp, LPARAM(WM_RBUTTONUP as isize)),
            (wp, LPARAM(WM_CONTEXTMENU as isize)),
        ]
    } else {
        let wp = WPARAM(uid as usize);
        vec![
            (wp, LPARAM(WM_RBUTTONDOWN as isize)),
            (wp, LPARAM(WM_RBUTTONUP as isize)),
        ]
    }
}

/// Builds the authentic Windows Explorer left-click callback message sequence for a tray icon.
fn build_tray_lclick_messages(
    uid: u32,
    version: u32,
    cursor_x: i32,
    cursor_y: i32,
) -> Vec<(WPARAM, LPARAM)> {
    if version >= 4 {
        let wp = WPARAM(pack_i16_pair(cursor_x, cursor_y));
        let pack_lp = |ev: u32| -> LPARAM {
            let lo = (ev & 0xFFFF) as isize;
            let hi = ((uid & 0xFFFF) as isize) << 16;
            LPARAM(lo | hi)
        };
        vec![
            (wp, pack_lp(WM_LBUTTONDOWN)),
            (wp, pack_lp(WM_LBUTTONUP)),
            (wp, pack_lp(NIN_SELECT)),
        ]
    } else if version == 3 {
        let wp = WPARAM(uid as usize);
        vec![
            (wp, LPARAM(WM_LBUTTONDOWN as isize)),
            (wp, LPARAM(WM_LBUTTONUP as isize)),
            (wp, LPARAM(NIN_SELECT as isize)),
        ]
    } else {
        let wp = WPARAM(uid as usize);
        vec![
            (wp, LPARAM(WM_LBUTTONDOWN as isize)),
            (wp, LPARAM(WM_LBUTTONUP as isize)),
        ]
    }
}

fn find_icon_index(
    icons: &[NativeTrayIcon],
    target_hwnd: isize,
    uid: u32,
    guid: Option<[u8; 16]>,
) -> Option<usize> {
    if let Some(g) = guid {
        if let Some(pos) = icons.iter().position(|i| i.guid == Some(g)) {
            return Some(pos);
        }
    }
    if target_hwnd != 0 {
        icons
            .iter()
            .position(|i| i.target_hwnd == target_hwnd && i.uid == uid)
    } else {
        None
    }
}

/// Applies a parsed `SHELLTRAYDATA` update to the live icon store.
/// Returns `true` if a non-Explorer icon was added or removed (worth refreshing TinyBar's count).
fn apply_parsed_tray_data(parsed: &ParsedShellTrayData, pid: u32, exe_path: String) -> bool {
    let mut store = native_icons_store()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let existing_idx = find_icon_index(&store, parsed.target_hwnd, parsed.uid, parsed.guid);

    match parsed.nim_msg {
        NIM_ADD => {
            if !exe_path.is_empty() {
                if let Ok(mut del) = deleted_tray_exes().lock() {
                    del.remove(&exe_path.to_lowercase());
                }
            }
            let init_version = if (parsed.flags & NIF_INFO) == 0 {
                parsed
                    .timeout_or_version
                    .filter(|&v| v == 3 || v == 4)
                    .unwrap_or(0)
            } else {
                0
            };
            if let Some(idx) = existing_idx {
                let ic = &mut store[idx];
                let prev_hidden = ic.hidden;
                if parsed.target_hwnd != 0 {
                    ic.target_hwnd = parsed.target_hwnd;
                }
                ic.uid = parsed.uid;
                if (parsed.flags & NIF_MESSAGE) != 0 && parsed.callback_msg != 0 {
                    ic.callback_msg = parsed.callback_msg;
                }
                if let Some(t) = &parsed.tip {
                    ic.tip = t.clone();
                }
                if let Some(h) = parsed.hidden_update {
                    ic.hidden = h;
                }
                if parsed.guid.is_some() {
                    ic.guid = parsed.guid;
                }
                if init_version != 0 {
                    ic.version = init_version;
                }
                if pid != 0 {
                    ic.pid = pid;
                }
                if !exe_path.is_empty() {
                    ic.exe_path = exe_path;
                }
                if !ic.exe_path.is_empty() {
                    if let Ok(mut del) = deleted_tray_exes().lock() {
                        del.remove(&ic.exe_path.to_lowercase());
                    }
                }
                prev_hidden && !ic.hidden && !is_ignored_tray_exe(&ic.exe_path)
            } else {
                let is_shell = is_ignored_tray_exe(&exe_path);
                store.push(NativeTrayIcon {
                    target_hwnd: parsed.target_hwnd,
                    uid: parsed.uid,
                    callback_msg: if (parsed.flags & NIF_MESSAGE) != 0 {
                        parsed.callback_msg
                    } else {
                        0
                    },
                    version: init_version,
                    guid: parsed.guid,
                    pid,
                    exe_path,
                    tip: parsed.tip.clone().unwrap_or_default(),
                    hidden: parsed.hidden_update.unwrap_or(false),
                });
                !is_shell
            }
        }
        NIM_MODIFY => {
            if let Some(idx) = existing_idx {
                let ic = &mut store[idx];
                let prev_hidden = ic.hidden;
                if parsed.target_hwnd != 0 {
                    ic.target_hwnd = parsed.target_hwnd;
                }
                if parsed.guid.is_some() {
                    ic.uid = parsed.uid;
                    ic.guid = parsed.guid;
                }
                if (parsed.flags & NIF_MESSAGE) != 0 && parsed.callback_msg != 0 {
                    ic.callback_msg = parsed.callback_msg;
                }
                if let Some(t) = &parsed.tip {
                    ic.tip = t.clone();
                }
                if let Some(h) = parsed.hidden_update {
                    ic.hidden = h;
                }
                if ic.pid == 0 && pid != 0 {
                    ic.pid = pid;
                }
                if ic.exe_path.is_empty() && !exe_path.is_empty() {
                    ic.exe_path = exe_path;
                }
                ic.hidden != prev_hidden && !is_ignored_tray_exe(&ic.exe_path)
            } else if parsed.target_hwnd != 0 {
                // App registered before TinyBar started and just sent NIM_MODIFY
                if !exe_path.is_empty() {
                    if let Ok(mut del) = deleted_tray_exes().lock() {
                        del.remove(&exe_path.to_lowercase());
                    }
                }
                let is_shell = is_ignored_tray_exe(&exe_path);
                store.push(NativeTrayIcon {
                    target_hwnd: parsed.target_hwnd,
                    uid: parsed.uid,
                    callback_msg: if (parsed.flags & NIF_MESSAGE) != 0 {
                        parsed.callback_msg
                    } else {
                        0
                    },
                    version: 0,
                    guid: parsed.guid,
                    pid,
                    exe_path,
                    tip: parsed.tip.clone().unwrap_or_default(),
                    hidden: parsed.hidden_update.unwrap_or(false),
                });
                !is_shell
            } else {
                false
            }
        }
        NIM_DELETE => {
            if let Some(idx) = existing_idx {
                let removed = store.remove(idx);
                if !removed.exe_path.is_empty() {
                    let lower = removed.exe_path.to_lowercase();
                    let still_has_live = store
                        .iter()
                        .any(|ic| !ic.hidden && ic.exe_path.to_lowercase() == lower);
                    if !still_has_live {
                        if let Ok(mut del) = deleted_tray_exes().lock() {
                            del.insert(lower);
                        }
                    }
                }
                !is_ignored_tray_exe(&removed.exe_path)
            } else {
                false
            }
        }
        NIM_SETVERSION => {
            if let (Some(idx), Some(v)) = (existing_idx, parsed.timeout_or_version) {
                store[idx].version = v;
            }
            false
        }
        _ => false,
    }
}

fn is_ignored_tray_exe(exe_path: &str) -> bool {
    let lower = exe_path.to_lowercase();
    lower.ends_with("\\explorer.exe") || lower.ends_with("\\tinybar.exe")
}

unsafe fn forward_copydata_to_explorer(
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
    fallback: LRESULT,
) -> LRESULT {
    if let Some(explorer) = taskbar_native::find_explorer_tray_hwnd() {
        // Never send back to the exact sender window (guards against self-loop stalls)
        if wparam.0 == explorer.0 as usize {
            return fallback;
        }
        let mut res: usize = 0;
        let sent = SendMessageTimeoutW(
            explorer,
            msg,
            wparam,
            lparam,
            SMTO_ABORTIFHUNG | SMTO_NORMAL,
            250,
            Some(&mut res),
        );
        if sent.0 != 0 {
            return LRESULT(res as isize);
        }
    }
    fallback
}

unsafe extern "system" fn proxy_tray_wndproc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let tc_msg = TASKBAR_CREATED_MSG.load(Ordering::Relaxed);
    if tc_msg != 0 && msg == tc_msg {
        if !BROADCASTING_TC.load(Ordering::SeqCst) {
            // Explorer restarted: keep our proxy above the newly created Explorer Shell_TrayWnd
            let _ = SetWindowPos(
                hwnd,
                HWND_TOPMOST,
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
            );
            if taskbar_native::is_native_hidden() {
                taskbar_native::ensure_native_taskbar_hidden();
            }
        }
        return LRESULT(0);
    }

    match msg {
        WM_COPYDATA => {
            let cds_ptr = lparam.0 as *const COPYDATASTRUCT;
            if !cds_ptr.is_null() {
                let cds = &*cds_ptr;
                if cds.dwData == SHELLTRAY_DWDATA_NOTIFY
                    && !cds.lpData.is_null()
                    && cds.cbData >= 32
                {
                    let len = (cds.cbData as usize).min(65536);
                    let slice = std::slice::from_raw_parts(cds.lpData as *const u8, len);
                    if let Some(parsed) = parse_shell_tray_data(slice) {
                        let mut pid = 0u32;
                        if parsed.target_hwnd != 0 {
                            let th = HWND(parsed.target_hwnd as *mut c_void);
                            GetWindowThreadProcessId(th, Some(&mut pid));
                        }
                        // Avoid OpenProcess syscalls on steady-state NIM_MODIFY ticks when exe_path is already cached
                        let need_exe = (parsed.nim_msg == NIM_ADD || parsed.nim_msg == NIM_MODIFY)
                            && {
                                let store = native_icons_store()
                                    .lock()
                                    .unwrap_or_else(|e| e.into_inner());
                                match find_icon_index(
                                    &store,
                                    parsed.target_hwnd,
                                    parsed.uid,
                                    parsed.guid,
                                ) {
                                    Some(idx) => store[idx].exe_path.is_empty(),
                                    None => true,
                                }
                            };
                        let exe_path = if need_exe {
                            exe_path_for_pid(pid)
                        } else {
                            String::new()
                        };
                        if apply_parsed_tray_data(&parsed, pid, exe_path) {
                            SetTimer(hwnd, TIMER_PROXY_SYNC, 250, None);
                        }
                    }
                    return forward_copydata_to_explorer(msg, wparam, lparam, LRESULT(1));
                }
                if cds.dwData == SHELLTRAY_DWDATA_RECT
                    && !cds.lpData.is_null()
                    && cds.cbData >= 40
                {
                    let len = (cds.cbData as usize).min(4096);
                    let slice = std::slice::from_raw_parts(cds.lpData as *const u8, len);
                    if let Some(q) = parse_rect_query(slice) {
                        let matched_rect = {
                            let anchor = recent_click_anchor()
                                .lock()
                                .unwrap_or_else(|e| e.into_inner());
                            anchor.as_ref().and_then(|a| {
                                if a.at.elapsed().as_millis() > 2500 {
                                    return None;
                                }
                                let guid_match = q.guid.is_some() && a.guid == q.guid;
                                let hwnd_match = q.target_hwnd != 0
                                    && a.target_hwnd == q.target_hwnd
                                    && a.uid == q.uid;
                                if guid_match || hwnd_match {
                                    Some(a.rect)
                                } else {
                                    None
                                }
                            })
                        };
                        if let Some(rc) = matched_rect {
                            if let Some(res) = pack_rect_lresult(q.query_type, rc) {
                                return res;
                            }
                        }
                    }
                    return forward_copydata_to_explorer(msg, wparam, lparam, LRESULT(0));
                }
                // Forward all other Shell_TrayWnd WM_COPYDATA (e.g. SHAppBarMessage dwData == 0)
                return forward_copydata_to_explorer(msg, wparam, lparam, LRESULT(0));
            }
            return LRESULT(0);
        }
        WM_COMMAND | WM_SYSCOMMAND => {
            if let Some(explorer) = taskbar_native::find_explorer_tray_hwnd() {
                let _ = PostMessageW(explorer, msg, wparam, lparam);
                return LRESULT(0);
            }
        }
        WM_TIMER => {
            if wparam.0 == TIMER_PROXY_SYNC {
                let _ = KillTimer(hwnd, TIMER_PROXY_SYNC);
                let main_raw = PROXY_MAIN_HWND.load(Ordering::Relaxed);
                let refresh_msg = PROXY_REFRESH_MSG.load(Ordering::Relaxed);
                if main_raw != 0 && refresh_msg != 0 {
                    let main_hwnd = HWND(main_raw as *mut c_void);
                    let _ = PostMessageW(main_hwnd, refresh_msg, WPARAM(0), LPARAM(0));
                }
            }
            return LRESULT(0);
        }
        _ => {}
    }
    DefWindowProcW(hwnd, msg, wparam, lparam)
}

/// Initializes a lightweight hidden `"Shell_TrayWnd"` notification proxy window that captures
/// live `Shell_NotifyIconW` registrations (while forwarding every message cleanly to Explorer)
/// so right-clicking any tray app opens its authentic original Windows context menu.
pub fn init_tray_proxy(main_hwnd: HWND, refresh_msg: u32) {
    PROXY_MAIN_HWND.store(main_hwnd.0 as isize, Ordering::SeqCst);
    PROXY_REFRESH_MSG.store(refresh_msg, Ordering::SeqCst);

    let existing = PROXY_TRAY_HWND.load(Ordering::SeqCst);
    if existing != 0 && unsafe { IsWindow(HWND(existing as *mut c_void)).as_bool() } {
        return;
    }

    unsafe {
        let tc = RegisterWindowMessageW(w!("TaskbarCreated"));
        TASKBAR_CREATED_MSG.store(tc, Ordering::SeqCst);

        let hinstance = GetModuleHandleW(None).unwrap_or_default();
        let class_name = w!("Shell_TrayWnd");
        let wc = WNDCLASSEXW {
            cbSize: size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(proxy_tray_wndproc),
            hInstance: hinstance.into(),
            lpszClassName: class_name,
            ..Default::default()
        };
        RegisterClassExW(&wc);

        let Ok(proxy_hwnd) = CreateWindowExW(
            WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
            class_name,
            w!(""),
            WS_POPUP,
            0,
            0,
            0,
            0,
            None,
            None,
            hinstance,
            None,
        ) else {
            return;
        };

        let _ = ChangeWindowMessageFilterEx(proxy_hwnd, WM_COPYDATA, MSGFLT_ALLOW, None);
        PROXY_TRAY_HWND.store(proxy_hwnd.0 as isize, Ordering::SeqCst);

        // Ask currently running tray apps to re-register their live notification icons
        if tc != 0 {
            BROADCASTING_TC.store(true, Ordering::SeqCst);
            let _ = SendNotifyMessageW(HWND_BROADCAST, tc, WPARAM(0), LPARAM(0));
            BROADCASTING_TC.store(false, Ordering::SeqCst);
        }

        // Single one-shot sync once initial TaskbarCreated replies arrive (0% idle CPU after)
        SetTimer(proxy_hwnd, TIMER_PROXY_SYNC, 700, None);
    }
}

/// Re-asserts our hidden proxy above Explorer's `Shell_TrayWnd` in Z-order if another
/// `"Shell_TrayWnd"` (e.g. Explorer when `replace_native_taskbar == false`) moved ahead of it.
pub fn ensure_proxy_topmost() {
    let raw = PROXY_TRAY_HWND.load(Ordering::SeqCst);
    if raw != 0 {
        unsafe {
            let hwnd = HWND(raw as *mut c_void);
            if IsWindow(hwnd).as_bool() {
                let first = FindWindowW(w!("Shell_TrayWnd"), None).unwrap_or_default();
                if first != hwnd {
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
}

/// Destroys TinyBar's `"Shell_TrayWnd"` notification proxy cleanly before restoring Explorer's bar.
pub fn shutdown_tray_proxy() {
    let raw = PROXY_TRAY_HWND.swap(0, Ordering::SeqCst);
    if raw != 0 {
        unsafe {
            let hwnd = HWND(raw as *mut c_void);
            let _ = KillTimer(hwnd, TIMER_PROXY_SYNC);
            if IsWindow(hwnd).as_bool() {
                let _ = DestroyWindow(hwnd);
            }
            let hinstance = GetModuleHandleW(None).unwrap_or_default();
            let _ = UnregisterClassW(w!("Shell_TrayWnd"), hinstance);
        }
    }
    if let Ok(mut store) = native_icons_store().lock() {
        store.clear();
    }
    if let Ok(mut del) = deleted_tray_exes().lock() {
        del.clear();
    }
    if let Ok(mut anchor) = recent_click_anchor().lock() {
        *anchor = None;
    }
}

struct TrayFlyoutState {
    hwnd: HWND,
    main_hwnd: HWND,
    order_saved_msg: u32,
    dpi: f32,
    material: BackdropMaterial,
    accent: AccentPreset,
    glass_opacity: u8,
    dark: bool,
    d2d: ID2D1Factory,
    _dwrite: IDWriteFactory,
    rt: ID2D1HwndRenderTarget,
    px_w: u32,
    px_h: u32,
    tooltip_fmt: IDWriteTextFormat,
    badge_fmt: IDWriteTextFormat,
    cols: usize,
    entries: Vec<TrayEntry>,
    bitmaps: HashMap<String, Option<ID2D1Bitmap>>,
    hovered: Option<usize>,
    tracking_mouse: bool,
    menu_open: bool,
    opening: bool,
    programmatic_hide: bool,
    pressed_idx: Option<usize>,
    press_pt: (f32, f32),
    dragging_idx: Option<usize>,
    drag_pos: (f32, f32),
    win_x: i32,
    win_y: i32,
    dip_w: f32,
    dip_h: f32,
    anim_start: Instant,
    last_anim_tick: Instant,
    anim_running: bool,
    hover_x: f32,
    hover_y: f32,
    hover_alpha: f32,
    hover_init: bool,
    slide_px: i32,
    last_deactivated: Option<Instant>,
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
    let local_app = std::env::var("LOCALAPPDATA").unwrap_or_default();
    let roaming_app = std::env::var("APPDATA").unwrap_or_default();
    let replacements: [(&str, &str); 6] = [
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
        ("{F1B32785-6FBA-4FCF-9D55-7B8E7F157091}", local_app.as_str()),
        ("{3EB685DB-65F9-4CF6-A03A-E3EF65729F3D}", roaming_app.as_str()),
    ];
    let upper = trimmed.to_uppercase();
    for (guid, target) in replacements {
        if !target.is_empty() && upper.starts_with(guid) {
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

/// Discovers currently running background tray applications by combining live
/// `Shell_NotifyIconW` registrations captured by TinyBar's proxy with Windows 11's
/// `HKCU\Control Panel\NotifyIconSettings` cross-referenced against running processes.
fn collect_tray_entries_raw() -> Vec<TrayEntry> {
    let mut entries = Vec::new();
    let mut seen_exes = HashSet::new();

    // 1. Live tray icons captured directly via WM_COPYDATA (freshest tooltips + exact callback targets)
    let live_snapshot: Vec<NativeTrayIcon> = {
        let mut store = native_icons_store()
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        store.retain(|ic| {
            ic.target_hwnd != 0 && unsafe { IsWindow(HWND(ic.target_hwnd as *mut c_void)).as_bool() }
        });
        store.clone()
    };

    let mut hidden_exes = HashSet::new();
    let mut seen_live_ids = HashSet::new();
    for ic in live_snapshot {
        let exe = if !ic.exe_path.is_empty() {
            ic.exe_path
        } else {
            exe_path_for_pid(ic.pid)
        };
        if is_ignored_tray_exe(&exe) {
            continue;
        }
        let dedup_key = exe.to_lowercase();
        if ic.hidden {
            if !dedup_key.is_empty() {
                hidden_exes.insert(dedup_key);
            }
            continue;
        }
        if ic.callback_msg == 0 {
            continue;
        }
        // Keep protected/PPL live icons even when OpenProcess cannot resolve exe_path, as long as
        // they have a valid callback target (name falls back to captured tooltip).
        if exe.is_empty() && ic.tip.trim().is_empty() {
            continue;
        }
        if !seen_live_ids.insert((ic.target_hwnd, ic.uid)) {
            continue;
        }
        if !dedup_key.is_empty() {
            seen_exes.insert(dedup_key);
        }
        let name = clean_tooltip(&ic.tip, &exe);
        entries.push(TrayEntry {
            name,
            exe_path: exe,
            pid: ic.pid,
            native_hwnd: ic.target_hwnd,
            native_uid: ic.uid,
        });
    }
    // Apps whose only live icon is explicitly NIS_HIDDEN must not be resurrected by NotifyIconSettings
    hidden_exes.retain(|k| !seen_exes.contains(k));
    let deleted_snapshot: HashSet<String> = deleted_tray_exes()
        .lock()
        .map(|g| g.clone())
        .unwrap_or_default();

    // 2. Fallback registry merge for running tray apps that did not answer TaskbarCreated
    let running = get_running_processes();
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
                if !hidden_exes.contains(&dedup_key)
                    && !deleted_snapshot.contains(&dedup_key)
                    && seen_exes.insert(dedup_key)
                {
                    let name = clean_tooltip(&raw_tip, live_exe);
                    entries.push(TrayEntry {
                        name,
                        exe_path: live_exe.clone(),
                        pid: *pid,
                        native_hwnd: 0,
                        native_uid: 0,
                    });
                }
            }
        }

        let _ = RegCloseKey(root_key);
    }

    entries
}

fn collect_tray_entries() -> Vec<TrayEntry> {
    let mut entries = collect_tray_entries_raw();
    let saved_order = Config::load().tray_order;
    sort_tray_entries(&mut entries, &saved_order);
    entries
}

fn sort_tray_entries(entries: &mut [TrayEntry], saved_order: &[String]) {
    let rank: HashMap<String, usize> = saved_order
        .iter()
        .enumerate()
        .map(|(i, p)| (p.to_lowercase(), i))
        .collect();
    entries.sort_by(|a, b| {
        let ra = rank.get(&a.exe_path.to_lowercase()).copied().unwrap_or(usize::MAX);
        let rb = rank.get(&b.exe_path.to_lowercase()).copied().unwrap_or(usize::MAX);
        ra.cmp(&rb)
            .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
    });
}

fn merge_tray_order(existing_order: &[String], current_entries: &[TrayEntry]) -> Vec<String> {
    let mut merged: Vec<String> = Vec::with_capacity(current_entries.len() + existing_order.len());
    let mut seen: HashSet<String> = HashSet::new();
    for e in current_entries {
        let k = e.exe_path.to_lowercase();
        if !k.is_empty() && seen.insert(k.clone()) {
            merged.push(k);
        }
    }
    for p in existing_order {
        let k = p.to_lowercase();
        if !k.is_empty() && seen.insert(k.clone()) {
            merged.push(k);
        }
    }
    merged
}

fn nearest_cell_index(dip_x: f32, dip_y: f32, count: usize, cols: usize) -> usize {
    if count <= 1 {
        return 0;
    }
    let cols = cols.max(1);
    let col = ((dip_x - PAD) / CELL_SZ)
        .floor()
        .clamp(0.0, (cols - 1) as f32) as usize;
    let row = ((dip_y - PAD) / CELL_SZ).floor().max(0.0) as usize;
    (row * cols + col).min(count - 1)
}

fn persist_tray_order(entries: &[TrayEntry], main_hwnd: HWND, msg: u32) {
    let mut cfg = Config::load();
    cfg.tray_order = merge_tray_order(&cfg.tray_order, entries);
    let _ = cfg.save();
    if !main_hwnd.is_invalid() && msg != 0 {
        unsafe {
            let _ = PostMessageW(main_hwnd, msg, WPARAM(0), LPARAM(0));
        }
    }
}

fn clear_tray_order(main_hwnd: HWND, msg: u32) {
    let mut cfg = Config::load();
    cfg.tray_order.clear();
    let _ = cfg.save();
    if !main_hwnd.is_invalid() && msg != 0 {
        unsafe {
            let _ = PostMessageW(main_hwnd, msg, WPARAM(0), LPARAM(0));
        }
    }
}

struct FindPidCtx {
    target_pid: u32,
    found: Option<HWND>,
}

unsafe extern "system" fn find_pid_window_proc(hwnd: HWND, lparam: LPARAM) -> BOOL {
    let ctx = &mut *(lparam.0 as *mut FindPidCtx);
    let mut pid = 0u32;
    GetWindowThreadProcessId(hwnd, Some(&mut pid));
    if pid != ctx.target_pid || !IsWindowVisible(hwnd).as_bool() {
        return BOOL(1);
    }
    // Skip tool windows, owned helper windows, zero-size hidden shells, and cloaked UWP windows
    let ex = GetWindowLongPtrW(hwnd, GWL_EXSTYLE) as u32;
    if (ex & WS_EX_TOOLWINDOW.0) != 0 {
        return BOOL(1);
    }
    if let Ok(owner) = GetWindow(hwnd, GW_OWNER) {
        if !owner.is_invalid() {
            return BOOL(1);
        }
    }
    let mut cloaked: u32 = 0;
    if DwmGetWindowAttribute(
        hwnd,
        DWMWA_CLOAKED,
        &mut cloaked as *mut u32 as *mut c_void,
        size_of::<u32>() as u32,
    )
    .is_ok()
        && cloaked != 0
    {
        return BOOL(1);
    }
    let mut rc = RECT::default();
    if GetWindowRect(hwnd, &mut rc).is_err() || (rc.right - rc.left) <= 1 || (rc.bottom - rc.top) <= 1
    {
        return BOOL(1);
    }
    ctx.found = Some(hwnd);
    BOOL(0)
}

fn dispatch_native_tray_lclick(
    owner_hwnd: HWND,
    icon: &NativeTrayIcon,
    icon_rect: Option<RECT>,
) -> bool {
    if icon.target_hwnd == 0 || icon.callback_msg == 0 {
        return false;
    }
    unsafe {
        let target_hwnd = HWND(icon.target_hwnd as *mut c_void);
        if !IsWindow(target_hwnd).as_bool() {
            return false;
        }
        let mut pt = POINT::default();
        let _ = GetCursorPos(&mut pt);
        let anchor_rect = icon_rect.unwrap_or(RECT {
            left: pt.x - 16,
            top: pt.y - 16,
            right: pt.x + 16,
            bottom: pt.y + 16,
        });
        {
            let mut slot = recent_click_anchor()
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            *slot = Some(RecentClickAnchor {
                target_hwnd: icon.target_hwnd,
                uid: icon.uid,
                guid: icon.guid,
                rect: anchor_rect,
                at: Instant::now(),
            });
        }
        let mut live_pid = icon.pid;
        GetWindowThreadProcessId(target_hwnd, Some(&mut live_pid));
        grant_foreground_to_tray_app(owner_hwnd, live_pid);
        let msgs = build_tray_lclick_messages(icon.uid, icon.version, pt.x, pt.y);
        let Some(&(first_wp, first_lp)) = msgs.first() else {
            return false;
        };
        if PostMessageW(target_hwnd, icon.callback_msg, first_wp, first_lp).is_err() {
            return false;
        }
        for &(wp, lp) in &msgs[1..] {
            let _ = PostMessageW(target_hwnd, icon.callback_msg, wp, lp);
        }
        true
    }
}

fn activate_tray_entry_with_ctx(entry: &TrayEntry, owner_hwnd: HWND, icon_rect: Option<RECT>) {
    // 1. Prefer authentic native tray left-click callback (WM_LBUTTONDOWN/UP + NIN_SELECT)
    //    so tray-only flyout apps (OneDrive, EarTrumpet, PowerToys, etc.) open natively.
    if let Some(icon) = find_live_native_icon(entry) {
        if dispatch_native_tray_lclick(owner_hwnd, &icon, icon_rect) {
            return;
        }
    }

    // 2. Fallback: activate an existing real top-level window belonging to this process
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
            taskbar_native::activate_popup(hwnd);
            return;
        }
    }

    // 3. Otherwise launch its executable (single-instance tray apps surface their UI)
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

fn activate_tray_entry(entry: &TrayEntry) {
    activate_tray_entry_with_ctx(entry, HWND::default(), None);
}

fn wide_z(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn open_file_location(exe_path: &str) {
    if exe_path.is_empty() {
        return;
    }
    let args = format!("/select,\"{}\"", exe_path);
    let w_args = wide_z(&args);
    unsafe {
        ShellExecuteW(
            HWND::default(),
            w!("open"),
            w!("explorer.exe"),
            PCWSTR(w_args.as_ptr()),
            PCWSTR::null(),
            SW_SHOW,
        );
    }
}

unsafe extern "system" fn close_pid_windows_proc(hwnd: HWND, lparam: LPARAM) -> BOOL {
    let target_pid = lparam.0 as u32;
    let mut pid = 0u32;
    GetWindowThreadProcessId(hwnd, Some(&mut pid));
    if pid == target_pid {
        let _ = PostMessageW(hwnd, WM_CLOSE, WPARAM(0), LPARAM(0));
    }
    BOOL(1)
}

fn close_tray_entry_windows(pid: u32) {
    if pid == 0 {
        return;
    }
    unsafe {
        let _ = EnumWindows(Some(close_pid_windows_proc), LPARAM(pid as isize));
    }
}

fn terminate_tray_entry(pid: u32) {
    if pid == 0 {
        return;
    }
    unsafe {
        if let Ok(proc_h) = OpenProcess(PROCESS_TERMINATE, false, pid) {
            let _ = TerminateProcess(proc_h, 0);
            let _ = CloseHandle(proc_h);
        }
    }
}

fn find_live_native_icon(entry: &TrayEntry) -> Option<NativeTrayIcon> {
    let mut store = native_icons_store()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    store.retain(|ic| {
        ic.target_hwnd != 0 && unsafe { IsWindow(HWND(ic.target_hwnd as *mut c_void)).as_bool() }
    });

    // 1. Exact captured (hwnd, uid) match
    if entry.native_hwnd != 0 {
        if let Some(ic) = store
            .iter()
            .find(|ic| {
                ic.target_hwnd == entry.native_hwnd
                    && ic.uid == entry.native_uid
                    && ic.callback_msg != 0
            })
            .cloned()
        {
            return Some(ic);
        }
    }

    // 2. Match by live PID
    if entry.pid != 0 {
        if let Some(ic) = store
            .iter()
            .find(|ic| !ic.hidden && ic.pid == entry.pid && ic.callback_msg != 0)
            .or_else(|| {
                store
                    .iter()
                    .find(|ic| ic.pid == entry.pid && ic.callback_msg != 0)
            })
            .cloned()
        {
            return Some(ic);
        }
    }

    // 3. Match by full exe path (Unicode-safe lowercase) or filename
    if !entry.exe_path.is_empty() {
        let entry_lower = entry.exe_path.to_lowercase();
        if let Some(ic) = store
            .iter()
            .find(|ic| {
                !ic.hidden && ic.callback_msg != 0 && ic.exe_path.to_lowercase() == entry_lower
            })
            .or_else(|| {
                store
                    .iter()
                    .find(|ic| ic.callback_msg != 0 && ic.exe_path.to_lowercase() == entry_lower)
            })
            .cloned()
        {
            return Some(ic);
        }

        if let Some(fname) = Path::new(&entry.exe_path)
            .file_name()
            .and_then(|s| s.to_str())
            .map(|s| s.to_lowercase())
        {
            if let Some(ic) = store
                .iter()
                .find(|ic| {
                    ic.callback_msg != 0
                        && Path::new(&ic.exe_path)
                            .file_name()
                            .and_then(|s| s.to_str())
                            .is_some_and(|f| f.to_lowercase() == fname)
                })
                .cloned()
            {
                return Some(ic);
            }
        }
    }

    None
}

/// Grants foreground activation rights to `target_pid` so its native `TrackPopupMenu`
/// pops up above the taskbar and dismisses cleanly when clicking outside.
unsafe fn grant_foreground_to_tray_app(owner_hwnd: HWND, target_pid: u32) {
    let pid_arg = if target_pid != 0 { target_pid } else { ASFW_ANY };
    if AllowSetForegroundWindow(pid_arg).is_ok() {
        return;
    }
    // When clicking a PinnedTray icon on the WS_EX_NOACTIVATE main bar, TinyBar isn't foreground yet.
    // Briefly attach to the foreground thread so SetForegroundWindow + AllowSetForegroundWindow succeed.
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
    if !owner_hwnd.is_invalid() {
        let _ = SetForegroundWindow(owner_hwnd);
    }
    if AllowSetForegroundWindow(pid_arg).is_err() {
        let _ = AllowSetForegroundWindow(ASFW_ANY);
    }
    if attached {
        let _ = AttachThreadInput(cur_thread, fg_thread, false);
    }
}

/// Primary Step 1: Dispatches authentic Windows tray right-click callback messages directly
/// to the application's notification window (works even while Explorer's taskbar is hidden).
fn dispatch_native_tray_rclick(
    owner_hwnd: HWND,
    icon: &NativeTrayIcon,
    icon_rect: Option<RECT>,
    hide_owner_on_send: bool,
) -> bool {
    if icon.target_hwnd == 0 || icon.callback_msg == 0 {
        return false;
    }
    unsafe {
        let target_hwnd = HWND(icon.target_hwnd as *mut c_void);
        if !IsWindow(target_hwnd).as_bool() {
            return false;
        }

        let mut pt = POINT::default();
        let _ = GetCursorPos(&mut pt);
        let anchor_rect = icon_rect.unwrap_or(RECT {
            left: pt.x - 16,
            top: pt.y - 16,
            right: pt.x + 16,
            bottom: pt.y + 16,
        });

        {
            let mut slot = recent_click_anchor()
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            *slot = Some(RecentClickAnchor {
                target_hwnd: icon.target_hwnd,
                uid: icon.uid,
                guid: icon.guid,
                rect: anchor_rect,
                at: Instant::now(),
            });
        }

        let mut live_pid = icon.pid;
        GetWindowThreadProcessId(target_hwnd, Some(&mut live_pid));

        // Probe UIPI with WM_NULL first: if target is elevated and blocks lower-integrity posts,
        // fail immediately before hiding TinyTray so we seamlessly fall back to TinyBar's menu.
        if PostMessageW(target_hwnd, WM_NULL, WPARAM(0), LPARAM(0)).is_err() {
            return false;
        }

        let msgs = build_tray_rclick_messages(icon.uid, icon.version, pt.x, pt.y);
        if msgs.is_empty() {
            return false;
        }

        // Transfer foreground to the target app BEFORE hiding TinyTray so SW_HIDE never wakes
        // the previously active app and races against the tray app's TrackPopupMenu.
        grant_foreground_to_tray_app(owner_hwnd, live_pid);
        let _ = SetForegroundWindow(target_hwnd);
        if hide_owner_on_send {
            hide_tray_window(owner_hwnd, false);
        }

        if PostMessageW(target_hwnd, icon.callback_msg, msgs[0].0, msgs[0].1).is_err() {
            return false;
        }
        for &(wp, lp) in &msgs[1..] {
            let _ = PostMessageW(target_hwnd, icon.callback_msg, wp, lp);
        }
        true
    }
}

/// Secondary Step 1b: If Windows' native taskbar is visible and an app ignored `TaskbarCreated`,
/// locates the matching Explorer tray button strictly inside `TrayNotifyWnd` / overflow island
/// via UI Automation and right-clicks it after hiding TinyTray.
fn try_open_native_tray_menu_via_uia(
    owner_hwnd: HWND,
    entry: &TrayEntry,
    hide_owner_on_send: bool,
) -> bool {
    if taskbar_native::is_native_hidden() {
        return false;
    }
    let name_lower = entry.name.to_lowercase();
    let stem_lower = Path::new(&entry.exe_path)
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .to_lowercase();

    unsafe {
        let Ok(uia): windows::core::Result<IUIAutomation> =
            CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER)
        else {
            return false;
        };
        let Ok(true_cond) = uia.CreateTrueCondition() else {
            return false;
        };

        let mut roots = Vec::with_capacity(2);
        if let Some(explorer_tray) = taskbar_native::find_explorer_tray_hwnd() {
            // Restrict strictly to TrayNotifyWnd so regular taskbar app buttons are never clicked
            if let Ok(notify_wnd) =
                FindWindowExW(explorer_tray, HWND::default(), w!("TrayNotifyWnd"), None)
            {
                if !notify_wnd.is_invalid() {
                    roots.push(notify_wnd);
                }
            }
        }
        if let Ok(overflow) = FindWindowW(w!("TopLevelWindowForOverflowXamlIsland"), None) {
            if !overflow.is_invalid() {
                roots.push(overflow);
            }
        }

        for root_hwnd in roots {
            if !IsWindowVisible(root_hwnd).as_bool() {
                continue;
            }
            let Ok(root_el) = uia.ElementFromHandle(root_hwnd) else {
                continue;
            };
            let Ok(all) = root_el.FindAll(TreeScope_Descendants, &true_cond) else {
                continue;
            };
            let len = all.Length().unwrap_or(0);
            for i in 0..len {
                let Ok(el) = all.GetElement(i) else {
                    continue;
                };
                if el.CurrentControlType().ok() != Some(UIA_ButtonControlTypeId) {
                    continue;
                }
                let el_name = el
                    .CurrentName()
                    .map(|b| b.to_string().to_lowercase())
                    .unwrap_or_default();
                if el_name.is_empty() {
                    continue;
                }
                let matches = (!name_lower.is_empty() && el_name.contains(&name_lower))
                    || (!stem_lower.is_empty() && el_name.contains(&stem_lower));
                if !matches {
                    continue;
                }
                if let Ok(rc) = el.CurrentBoundingRectangle() {
                    let w = rc.right - rc.left;
                    let h = rc.bottom - rc.top;
                    if w > 4 && h > 4 {
                        if hide_owner_on_send {
                            hide_tray_window(owner_hwnd, false);
                        }
                        let cx = rc.left + w / 2;
                        let cy = rc.top + h / 2;
                        let _ = SetCursorPos(cx, cy);
                        let inputs = [
                            INPUT {
                                r#type: INPUT_MOUSE,
                                Anonymous: INPUT_0 {
                                    mi: MOUSEINPUT {
                                        dwFlags: MOUSEEVENTF_RIGHTDOWN,
                                        ..Default::default()
                                    },
                                },
                            },
                            INPUT {
                                r#type: INPUT_MOUSE,
                                Anonymous: INPUT_0 {
                                    mi: MOUSEINPUT {
                                        dwFlags: MOUSEEVENTF_RIGHTUP,
                                        ..Default::default()
                                    },
                                },
                            },
                        ];
                        SendInput(&inputs, size_of::<INPUT>() as i32);
                        return true;
                    }
                }
            }
        }
    }
    false
}

/// Opens the application's authentic original native Windows tray context menu.
fn try_open_native_tray_menu(
    owner_hwnd: HWND,
    entry: &TrayEntry,
    icon_rect: Option<RECT>,
    hide_owner_on_send: bool,
) -> bool {
    if let Some(icon) = find_live_native_icon(entry) {
        if dispatch_native_tray_rclick(owner_hwnd, &icon, icon_rect, hide_owner_on_send) {
            return true;
        }
    }
    try_open_native_tray_menu_via_uia(owner_hwnd, entry, hide_owner_on_send)
}

enum TrayMenuAction {
    None,
    Open,
    OpenFolder,
    TogglePinBar,
    MoveFirst,
    MoveLast,
    ResetOrder,
    CloseWindow,
    KillProcess,
}

/// Hybrid Step 2 (fallback): TinyBar's own reliable context menu for a tray app.
fn show_tray_context_menu(
    hwnd: HWND,
    entry: &TrayEntry,
    idx: usize,
    total: usize,
    has_custom_order: bool,
    is_pinned_bar: bool,
) -> TrayMenuAction {
    unsafe {
        let Ok(menu) = CreatePopupMenu() else {
            return TrayMenuAction::None;
        };

        let open_label = format!("Abrir {}", entry.name);
        let w_open = wide_z(&open_label);
        let _ = AppendMenuW(menu, MF_STRING, ID_TRAY_OPEN, PCWSTR(w_open.as_ptr()));

        if !entry.exe_path.is_empty() {
            let pin_label = if is_pinned_bar {
                "Quitar de la barra"
            } else {
                "Fijar en la barra"
            };
            let w_pin = wide_z(pin_label);
            let _ = AppendMenuW(menu, MF_STRING, ID_TRAY_TOGGLE_PIN_BAR, PCWSTR(w_pin.as_ptr()));

            let w_dir = wide_z("Abrir ubicación del archivo");
            let _ = AppendMenuW(menu, MF_STRING, ID_TRAY_OPEN_FOLDER, PCWSTR(w_dir.as_ptr()));
        }

        if total > 1 || has_custom_order {
            let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
            if idx > 0 {
                let w_first = wide_z("Mover al inicio");
                let _ = AppendMenuW(menu, MF_STRING, ID_TRAY_MOVE_FIRST, PCWSTR(w_first.as_ptr()));
            }
            if idx + 1 < total {
                let w_last = wide_z("Mover al final");
                let _ = AppendMenuW(menu, MF_STRING, ID_TRAY_MOVE_LAST, PCWSTR(w_last.as_ptr()));
            }
            if has_custom_order {
                let w_reset = wide_z("Restablecer orden");
                let _ = AppendMenuW(menu, MF_STRING, ID_TRAY_RESET_ORDER, PCWSTR(w_reset.as_ptr()));
            }
        }

        let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
        let w_close = wide_z("Cerrar ventana");
        let _ = AppendMenuW(menu, MF_STRING, ID_TRAY_CLOSE_WIN, PCWSTR(w_close.as_ptr()));
        let w_kill = wide_z("Finalizar proceso");
        let _ = AppendMenuW(menu, MF_STRING, ID_TRAY_KILL_PROC, PCWSTR(w_kill.as_ptr()));

        let mut pt = POINT::default();
        let _ = GetCursorPos(&mut pt);
        // Win32 KB135788: reliably acquire foreground before TrackPopupMenu and post WM_NULL after
        // so menus opened from WS_EX_NOACTIVATE PinnedTray dismiss cleanly on outside clicks.
        taskbar_native::activate_popup(hwnd);

        let cmd = TrackPopupMenu(
            menu,
            TPM_LEFTALIGN | TPM_BOTTOMALIGN | TPM_RETURNCMD | TPM_NONOTIFY,
            pt.x,
            pt.y,
            0,
            hwnd,
            None,
        );
        let _ = PostMessageW(hwnd, WM_NULL, WPARAM(0), LPARAM(0));
        let _ = DestroyMenu(menu);

        match cmd.0 as usize {
            ID_TRAY_OPEN => TrayMenuAction::Open,
            ID_TRAY_OPEN_FOLDER => TrayMenuAction::OpenFolder,
            ID_TRAY_TOGGLE_PIN_BAR => TrayMenuAction::TogglePinBar,
            ID_TRAY_MOVE_FIRST => TrayMenuAction::MoveFirst,
            ID_TRAY_MOVE_LAST => TrayMenuAction::MoveLast,
            ID_TRAY_RESET_ORDER => TrayMenuAction::ResetOrder,
            ID_TRAY_CLOSE_WIN => TrayMenuAction::CloseWindow,
            ID_TRAY_KILL_PROC => TrayMenuAction::KillProcess,
            _ => TrayMenuAction::None,
        }
    }
}

fn compute_grid_dimensions(count: usize) -> (usize, f32, f32) {
    let grid_cols = if count > 24 {
        6
    } else if count > 16 {
        5
    } else {
        TRAY_COLS
    };
    let cols = if count == 0 { 1 } else { count.min(grid_cols) };
    let rows = if count == 0 {
        1
    } else {
        count.div_ceil(grid_cols)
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
    (grid_cols, dip_w, dip_h)
}

impl TrayFlyoutState {
    fn scale(&self) -> f32 {
        (self.dpi / 96.0).max(1.0)
    }

    /// Recomputes grid columns, DIP size, pixel size and resizes the Direct2D target only when needed.
    /// Returns `(dpi_changed, size_changed)`.
    fn sync_grid_geometry(&mut self, dpi: f32) -> (bool, bool) {
        let (grid_cols, dip_w, dip_h) = compute_grid_dimensions(self.entries.len());
        self.cols = grid_cols;
        let scale = dpi / 96.0;
        let px_w = (dip_w * scale).round().max(1.0) as u32;
        let px_h = (dip_h * scale).round().max(1.0) as u32;
        let dpi_changed = (self.dpi - dpi).abs() > 0.1;
        let size_changed = dpi_changed || self.px_w != px_w || self.px_h != px_h;

        self.dpi = dpi;
        self.dip_w = dip_w;
        self.dip_h = dip_h;
        self.px_w = px_w;
        self.px_h = px_h;
        unsafe {
            if dpi_changed {
                self.rt.SetDpi(dpi, dpi);
            }
            if size_changed {
                let _ = self.rt.Resize(&D2D_SIZE_U {
                    width: px_w,
                    height: px_h,
                });
            }
        }
        (dpi_changed, size_changed)
    }

    fn start_anim(&mut self) {
        if !crate::system_info::animations_enabled() {
            return;
        }
        self.last_anim_tick = Instant::now();
        if !self.anim_running {
            self.anim_running = true;
            unsafe {
                let _ = SetTimer(self.hwnd, TIMER_TRAY_ANIM, 16, None);
            }
        }
    }

    fn snap_hover(&mut self) {
        if self.dragging_idx.is_none() {
            if let Some(i) = self.hovered {
                let r = self.cell_rect(i);
                self.hover_x = r.left;
                self.hover_y = r.top;
                self.hover_alpha = 1.0;
                self.hover_init = true;
                return;
            }
        }
        self.hover_alpha = 0.0;
        self.hover_init = false;
    }

    fn cell_rect(&self, idx: usize) -> D2D_RECT_F {
        let cols = self.cols.max(1);
        let col = idx % cols;
        let row = idx / cols;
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
        // Use full un-inset cell bounds to eliminate the 4px hover dead-zone flicker between icons
        let cols = self.cols.max(1);
        for i in 0..self.entries.len() {
            let col = i % cols;
            let row = i / cols;
            let x = PAD + col as f32 * CELL_SZ;
            let y = PAD + row as f32 * CELL_SZ;
            if dip_x >= x && dip_x < x + CELL_SZ && dip_y >= y && dip_y < y + CELL_SZ {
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
                self.bitmaps.clear();
                self.request_paint();
            }
        }
    }

    fn paint(&mut self) {
        for entry in &self.entries {
            if !entry.exe_path.is_empty() && !self.bitmaps.contains_key(&entry.exe_path) {
                let icon_opt = match get_cached_tray_icon(&entry.exe_path) {
                    Some(cached) => cached,
                    None => {
                        let extracted = extract_icon_from_path(&entry.exe_path);
                        store_cached_tray_icon(&entry.exe_path, extracted.clone());
                        extracted
                    }
                };
                let bmp = icon_opt.and_then(|rgba| rgba.to_d2d_bitmap(&self.rt));
                self.bitmaps.insert(entry.exe_path.clone(), bmp);
            }
        }

        let dark = self.dark;
        let w = self.dip_w;
        let h = self.dip_h;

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

            // Smooth sliding hover pill behind grid icons
            if self.dragging_idx.is_none() && self.hover_alpha > 0.01 {
                let hov_col = rgba(
                    hover_bg.r,
                    hover_bg.g,
                    hover_bg.b,
                    hover_bg.a * self.hover_alpha,
                );
                if let Ok(hov_b) = self.rt.CreateSolidColorBrush(&hov_col, None) {
                    let cell_sz = CELL_SZ - 4.0;
                    let rr = D2D1_ROUNDED_RECT {
                        rect: D2D_RECT_F {
                            left: self.hover_x,
                            top: self.hover_y,
                            right: self.hover_x + cell_sz,
                            bottom: self.hover_y + cell_sz,
                        },
                        radiusX: 7.0,
                        radiusY: 7.0,
                    };
                    self.rt.FillRoundedRectangle(&rr, &hov_b);
                }
            }

            // Icon grid
            for (i, entry) in self.entries.iter().enumerate() {
                let r = self.cell_rect(i);
                if self.dragging_idx == Some(i) {
                    // Subtle drop-target placeholder slot while dragging
                    let rr = D2D1_ROUNDED_RECT {
                        rect: r,
                        radiusX: 7.0,
                        radiusY: 7.0,
                    };
                    self.rt.FillRoundedRectangle(&rr, &hover_brush);
                    if let Ok(slot_border) = self.rt.CreateSolidColorBrush(&border_col, None) {
                        self.rt.DrawRoundedRectangle(&rr, &slot_border, 1.0, None);
                    }
                    continue;
                }

                let is_hov = self.dragging_idx.is_none() && self.hovered == Some(i);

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

            // Floating dragged icon rendered on top of all cells
            if let Some(drag_i) = self.dragging_idx {
                if let Some(entry) = self.entries.get(drag_i) {
                    let cx = self.drag_pos.0.clamp(PAD + 8.0, (w - PAD - 8.0).max(PAD + 8.0));
                    let cy = self.drag_pos.1.clamp(PAD + 8.0, (h - PAD - 8.0).max(PAD + 8.0));
                    let pill_half = (CELL_SZ - 4.0) * 0.5;
                    let pr = D2D_RECT_F {
                        left: cx - pill_half,
                        top: cy - pill_half,
                        right: cx + pill_half,
                        bottom: cy + pill_half,
                    };
                    let rr = D2D1_ROUNDED_RECT {
                        rect: pr,
                        radiusX: 7.0,
                        radiusY: 7.0,
                    };
                    self.rt.FillRoundedRectangle(&rr, &hover_brush);
                    let icon_sz = 20.0_f32;
                    let ix = cx - icon_sz * 0.5;
                    let iy = cy - icon_sz * 0.5;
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
                            0.95,
                            D2D1_BITMAP_INTERPOLATION_MODE_LINEAR,
                            None,
                        );
                    } else {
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
                        draw_text(&self.rt, &self.badge_fmt, &ch, pr, &fg_brush);
                    }
                }
            }

            let res = self.rt.EndDraw(None, None);
            if crate::theme::is_recreate_target(&res) {
                self.recreate_target();
            }
        }
    }

    fn hover_tooltip_cmd(&self) -> Option<TooltipCmd> {
        let idx = self.hovered?;
        let entry = self.entries.get(idx)?;
        let r = self.cell_rect(idx);
        let sc = self.scale();
        let cx = self.win_x + (((r.left + r.right) * 0.5) * sc).round() as i32;
        let cy = self.win_y + (r.top * sc).round() as i32;
        Some((
            entry.name.clone(),
            cx,
            cy,
            self.material,
            self.glass_opacity,
            self.dark,
        ))
    }
}

type TooltipCmd = (String, i32, i32, BackdropMaterial, u8, bool);

fn apply_tooltip_cmd(cmd: Option<TooltipCmd>) {
    if let Some((name, cx, cy, mat, op, dark)) = cmd {
        tooltip::show(&name, cx, cy, mat, op, dark);
    } else {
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

fn loword(val: usize) -> i16 {
    (val & 0xFFFF) as i16
}

fn hiword(val: usize) -> i16 {
    ((val >> 16) & 0xFFFF) as i16
}

unsafe fn hide_tray_window(hwnd: HWND, record_deactivate: bool) {
    let _ = KillTimer(hwnd, TIMER_TRAY_ANIM);
    tooltip::hide();
    TRAY_STATE.with(|cell| {
        if let Ok(mut b) = cell.try_borrow_mut() {
            if let Some(st) = b.as_mut() {
                st.programmatic_hide = true;
            }
        }
    });
    let _ = ShowWindow(hwnd, SW_HIDE);
    TRAY_STATE.with(|cell| {
        if let Ok(mut b) = cell.try_borrow_mut() {
            if let Some(st) = b.as_mut() {
                st.programmatic_hide = false;
                st.hovered = None;
                st.pressed_idx = None;
                st.dragging_idx = None;
                st.tracking_mouse = false;
                st.anim_running = false;
                st.hover_alpha = 0.0;
                st.hover_init = false;
                st.last_deactivated = if record_deactivate {
                    Some(Instant::now())
                } else {
                    None
                };
            }
        }
    });
}

unsafe extern "system" fn tray_wndproc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_ERASEBKGND => return LRESULT(1),
        WM_NCACTIVATE => return LRESULT(1),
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
                let mut had_capture = false;
                let should_hide = TRAY_STATE.with(|cell| {
                    if let Ok(mut b) = cell.try_borrow_mut() {
                        if let Some(st) = b.as_mut() {
                            if st.menu_open || st.opening || st.programmatic_hide {
                                return false;
                            }
                            had_capture = st.pressed_idx.is_some() || st.dragging_idx.is_some();
                            st.pressed_idx = None;
                            st.dragging_idx = None;
                            return true;
                        }
                    }
                    false
                });
                if had_capture {
                    let _ = ReleaseCapture();
                }
                if should_hide {
                    hide_tray_window(hwnd, true);
                }
            }
            return LRESULT(0);
        }
        WM_DPICHANGED => {
            let new_dpi = ((wparam.0 & 0xFFFF) as f32).max(96.0);
            let suggested = if lparam.0 != 0 {
                Some(*(lparam.0 as *const RECT))
            } else {
                None
            };
            let mut pos_cmd: Option<(i32, i32, i32, i32)> = None;
            TRAY_STATE.with(|cell| {
                if let Ok(mut b) = cell.try_borrow_mut() {
                    if let Some(st) = b.as_mut() {
                        let sc = new_dpi / 96.0;
                        let px_w = (st.dip_w * sc).round().max(1.0) as i32;
                        let px_h = (st.dip_h * sc).round().max(1.0) as i32;
                        st.dpi = new_dpi;
                        st.px_w = px_w as u32;
                        st.px_h = px_h as u32;
                        st.rt.SetDpi(new_dpi, new_dpi);
                        let _ = st.rt.Resize(&D2D_SIZE_U {
                            width: st.px_w,
                            height: st.px_h,
                        });
                        if let Some(rc) = suggested {
                            st.win_x = rc.left;
                            st.win_y = rc.top;
                        }
                        pos_cmd = Some((st.win_x, st.win_y, px_w, px_h));
                    }
                }
            });
            if let Some((x, y, w, h)) = pos_cmd {
                let _ = SetWindowPos(hwnd, HWND_TOPMOST, x, y, w, h, SWP_NOACTIVATE);
                let _ = InvalidateRect(hwnd, None, false);
            }
            return LRESULT(0);
        }
        WM_TRAY_READY => {
            if let Ok(mut g) = PENDING_TRAY_ENTRIES.lock() {
                if let Some(entries) = g.take() {
                    let mut resize_op: Option<(i32, i32, i32, i32)> = None;
                    TRAY_STATE.with(|cell| {
                        if let Ok(mut b) = cell.try_borrow_mut() {
                            if let Some(st) = b.as_mut() {
                                if !IsWindowVisible(st.hwnd).as_bool() || st.dragging_idx.is_some()
                                {
                                    return;
                                }
                                let unchanged = st.entries.len() == entries.len()
                                    && st
                                        .entries
                                        .iter()
                                        .zip(entries.iter())
                                        .all(|(a, b)| a.exe_path == b.exe_path && a.pid == b.pid && a.name == b.name);
                                if unchanged {
                                    return;
                                }
                                let old_w = st.px_w as i32;
                                let old_h = st.px_h as i32;
                                st.entries = entries;
                                let active_paths: HashSet<&str> =
                                    st.entries.iter().map(|e| e.exe_path.as_str()).collect();
                                st.bitmaps
                                    .retain(|k, _| active_paths.contains(k.as_str()));
                                st.hovered = st.hovered.filter(|&i| i < st.entries.len());
                                let (_, size_changed) = st.sync_grid_geometry(st.dpi);
                                if size_changed {
                                    // Keep bottom-center anchored cleanly above the tray chevron
                                    st.win_x += (old_w - st.px_w as i32) / 2;
                                    st.win_y += old_h - st.px_h as i32;
                                    resize_op = Some((
                                        st.win_x,
                                        st.win_y,
                                        st.px_w as i32,
                                        st.px_h as i32,
                                    ));
                                }
                                st.request_paint();
                            }
                        }
                    });
                    if let Some((x, y, w, h)) = resize_op {
                        let _ = SetWindowPos(hwnd, HWND_TOPMOST, x, y, w, h, SWP_NOACTIVATE);
                    }
                }
            }
            return LRESULT(0);
        }
        WM_CAPTURECHANGED => {
            TRAY_STATE.with(|cell| {
                if let Ok(mut b) = cell.try_borrow_mut() {
                    if let Some(st) = b.as_mut() {
                        if st.pressed_idx.is_some() || st.dragging_idx.is_some() {
                            st.pressed_idx = None;
                            st.dragging_idx = None;
                            st.request_paint();
                        }
                    }
                }
            });
            return LRESULT(0);
        }
        WM_TIMER => {
            if wparam.0 == TIMER_TRAY_ANIM {
                struct TrayAnimStep {
                    wx: i32,
                    cy: i32,
                    pos_changed: bool,
                    need_paint: bool,
                    stop: bool,
                }
                let mut anim_step: Option<TrayAnimStep> = None;
                TRAY_STATE.with(|cell| {
                    if let Ok(mut b) = cell.try_borrow_mut() {
                        if let Some(st) = b.as_mut() {
                            let dt = st.last_anim_tick.elapsed().as_secs_f32().clamp(0.001, 0.05);
                            st.last_anim_tick = Instant::now();

                            let mut still_running = false;
                            let mut need_paint = false;

                            // 1. Entrance slide (230 ms ease_out_cubic)
                            let mut cur_y = st.win_y;
                            let mut pos_changed = false;
                            if st.slide_px > 0 {
                                let t = (st.anim_start.elapsed().as_secs_f32() / 0.230)
                                    .clamp(0.0, 1.0);
                                let eased = anim::ease_out_cubic(t);
                                cur_y = st.win_y
                                    + ((1.0 - eased) * st.slide_px as f32).round() as i32;
                                pos_changed = true;
                                if t < 1.0 {
                                    still_running = true;
                                } else {
                                    st.slide_px = 0;
                                    cur_y = st.win_y;
                                }
                            }

                            // 2. Smooth sliding cell hover highlight
                            let prev_a = st.hover_alpha;
                            let prev_x = st.hover_x;
                            let prev_y = st.hover_y;
                            let target_cell = if st.dragging_idx.is_none() {
                                st.hovered.map(|i| st.cell_rect(i))
                            } else {
                                None
                            };
                            if let Some(r) = target_cell {
                                if !st.hover_init || st.hover_alpha < 0.02 {
                                    st.hover_x = r.left;
                                    st.hover_y = r.top;
                                    st.hover_init = true;
                                } else {
                                    if anim::step_toward(&mut st.hover_x, r.left, 14.0, dt, 0.15) {
                                        still_running = true;
                                    }
                                    if anim::step_toward(&mut st.hover_y, r.top, 14.0, dt, 0.15) {
                                        still_running = true;
                                    }
                                }
                                if anim::step_toward(&mut st.hover_alpha, 1.0, 12.0, dt, 0.008) {
                                    still_running = true;
                                }
                            } else if anim::step_toward(&mut st.hover_alpha, 0.0, 12.0, dt, 0.008) {
                                still_running = true;
                            } else if st.hover_alpha <= 0.0 {
                                st.hover_init = false;
                            }

                            if (st.hover_alpha - prev_a).abs() > 0.001
                                || (st.hover_x - prev_x).abs() > 0.01
                                || (st.hover_y - prev_y).abs() > 0.01
                            {
                                need_paint = true;
                            }

                            if !still_running {
                                st.anim_running = false;
                            }
                            anim_step = Some(TrayAnimStep {
                                wx: st.win_x,
                                cy: cur_y,
                                pos_changed,
                                need_paint,
                                stop: !still_running,
                            });
                        }
                    }
                });
                if let Some(step) = anim_step {
                    if step.pos_changed {
                        let _ = SetWindowPos(
                            hwnd,
                            HWND_TOPMOST,
                            step.wx,
                            step.cy,
                            0,
                            0,
                            SWP_NOSIZE | SWP_NOACTIVATE,
                        );
                    }
                    if step.need_paint {
                        let _ = InvalidateRect(hwnd, None, false);
                    }
                    if step.stop {
                        let _ = KillTimer(hwnd, TIMER_TRAY_ANIM);
                    }
                }
            }
            return LRESULT(0);
        }
        WM_KEYDOWN => {
            let vk = wparam.0 as u16;
            if vk == VK_ESCAPE.0 {
                let had_capture = TRAY_STATE.with(|cell| {
                    if let Ok(mut b) = cell.try_borrow_mut() {
                        if let Some(st) = b.as_mut() {
                            let cap = st.pressed_idx.is_some() || st.dragging_idx.is_some();
                            st.pressed_idx = None;
                            st.dragging_idx = None;
                            return cap;
                        }
                    }
                    false
                });
                if had_capture {
                    let _ = ReleaseCapture();
                }
                hide_tray_window(hwnd, false);
                return LRESULT(0);
            } else if vk == 0x0D {
                // Enter activates the highlighted tray app
                let mut chosen: Option<(TrayEntry, RECT)> = None;
                TRAY_STATE.with(|cell| {
                    if let Ok(b) = cell.try_borrow() {
                        if let Some(st) = b.as_ref() {
                            if let Some(idx) = st.hovered {
                                if let Some(e) = st.entries.get(idx).cloned() {
                                    let sc = st.scale();
                                    let cr = st.cell_rect(idx);
                                    let rc = RECT {
                                        left: st.win_x + (cr.left * sc).round() as i32,
                                        top: st.win_y + (cr.top * sc).round() as i32,
                                        right: st.win_x + (cr.right * sc).round() as i32,
                                        bottom: st.win_y + (cr.bottom * sc).round() as i32,
                                    };
                                    chosen = Some((e, rc));
                                }
                            }
                        }
                    }
                });
                if let Some((entry, rc)) = chosen {
                    hide_tray_window(hwnd, false);
                    activate_tray_entry_with_ctx(&entry, hwnd, Some(rc));
                }
                return LRESULT(0);
            } else if matches!(vk, 0x25..=0x28) {
                // Arrow key navigation (Left/Up/Right/Down)
                let mut tip_update: Option<Option<TooltipCmd>> = None;
                TRAY_STATE.with(|cell| {
                    if let Ok(mut b) = cell.try_borrow_mut() {
                        if let Some(st) = b.as_mut() {
                            if st.entries.is_empty() {
                                return;
                            }
                            let len = st.entries.len();
                            let cols = st.cols.max(1);
                            let cur = st.hovered.unwrap_or(0);
                            let next = match vk {
                                0x25 => cur.saturating_sub(1),
                                0x27 => (cur + 1).min(len - 1),
                                0x26 => cur.saturating_sub(cols),
                                _ => (cur + cols).min(len - 1),
                            };
                            if st.hovered != Some(next) {
                                st.hovered = Some(next);
                                tip_update = Some(st.hover_tooltip_cmd());
                                if crate::system_info::animations_enabled() {
                                    st.start_anim();
                                } else {
                                    st.snap_hover();
                                }
                                st.request_paint();
                            }
                        }
                    }
                });
                if let Some(cmd) = tip_update {
                    apply_tooltip_cmd(cmd);
                }
                return LRESULT(0);
            }
        }
        WM_LBUTTONDOWN => {
            tooltip::hide();
            let px = loword(lparam.0 as usize) as f32;
            let py = hiword(lparam.0 as usize) as f32;
            let mut captured = false;
            TRAY_STATE.with(|cell| {
                if let Ok(mut b) = cell.try_borrow_mut() {
                    if let Some(st) = b.as_mut() {
                        let sc = st.scale();
                        let dx = px / sc;
                        let dy = py / sc;
                        if let Some(idx) = st.hit_test(dx, dy) {
                            st.pressed_idx = Some(idx);
                            st.press_pt = (dx, dy);
                            st.dragging_idx = None;
                            st.drag_pos = (dx, dy);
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
        WM_MOUSEMOVE => {
            let px = loword(lparam.0 as usize) as f32;
            let py = hiword(lparam.0 as usize) as f32;
            let mut tip_update: Option<Option<TooltipCmd>> = None;
            let mut tip_leave = false;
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
                        let dx = px / sc;
                        let dy = py / sc;

                        if let Some(pressed) = st.pressed_idx {
                            if st.dragging_idx.is_none() {
                                let dist = (dx - st.press_pt.0).hypot(dy - st.press_pt.1);
                                if dist >= DRAG_THRESHOLD_DIP {
                                    st.dragging_idx = Some(pressed);
                                    tip_update = Some(None);
                                }
                            }
                            if let Some(cur_idx) = st.dragging_idx {
                                st.drag_pos = (dx, dy);
                                let target = nearest_cell_index(dx, dy, st.entries.len(), st.cols);
                                if target != cur_idx && cur_idx < st.entries.len() {
                                    let item = st.entries.remove(cur_idx);
                                    st.entries.insert(target, item);
                                    st.dragging_idx = Some(target);
                                    st.hovered = Some(target);
                                }
                                st.request_paint();
                                return;
                            }
                        }

                        let next = st.hit_test(dx, dy);
                        if next != st.hovered {
                            st.hovered = next;
                            if next.is_some() {
                                tip_update = Some(st.hover_tooltip_cmd());
                            } else {
                                tip_leave = true;
                            }
                            if crate::system_info::animations_enabled() {
                                st.start_anim();
                            } else {
                                st.snap_hover();
                            }
                            st.request_paint();
                        }
                    }
                }
            });
            // Invariant 1: execute tooltip ShowWindow/SetWindowPos outside TRAY_STATE borrow
            if let Some(cmd) = tip_update {
                apply_tooltip_cmd(cmd);
            }
            if tip_leave {
                tooltip::hide_soon();
            }
            return LRESULT(0);
        }
        WM_MOUSELEAVE => {
            tooltip::hide_soon();
            TRAY_STATE.with(|cell| {
                if let Ok(mut b) = cell.try_borrow_mut() {
                    if let Some(st) = b.as_mut() {
                        st.tracking_mouse = false;
                        if st.dragging_idx.is_none() && st.hovered.is_some() {
                            st.hovered = None;
                            if crate::system_info::animations_enabled() {
                                st.start_anim();
                            } else {
                                st.snap_hover();
                            }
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
            let mut clicked: Option<(TrayEntry, RECT)> = None;
            let mut finished_drag: Option<(Vec<TrayEntry>, HWND, u32)> = None;
            let mut had_capture = false;
            // Read & clear drag/press state BEFORE ReleaseCapture() so synchronous WM_CAPTURECHANGED
            // does not wipe dragging_idx/pressed_idx before we inspect them.
            TRAY_STATE.with(|cell| {
                if let Ok(mut b) = cell.try_borrow_mut() {
                    if let Some(st) = b.as_mut() {
                        let pressed = st.pressed_idx.take();
                        let was_dragging = st.dragging_idx.take().is_some();
                        had_capture = pressed.is_some() || was_dragging;
                        if was_dragging {
                            finished_drag = Some((
                                st.entries.clone(),
                                st.main_hwnd,
                                st.order_saved_msg,
                            ));
                            st.request_paint();
                        } else {
                            let sc = st.scale();
                            if let Some(idx) = st.hit_test(px / sc, py / sc) {
                                if pressed == Some(idx) {
                                    if let Some(entry) = st.entries.get(idx).cloned() {
                                        let cr = st.cell_rect(idx);
                                        let rc = RECT {
                                            left: st.win_x + (cr.left * sc).round() as i32,
                                            top: st.win_y + (cr.top * sc).round() as i32,
                                            right: st.win_x + (cr.right * sc).round() as i32,
                                            bottom: st.win_y + (cr.bottom * sc).round() as i32,
                                        };
                                        clicked = Some((entry, rc));
                                    }
                                }
                            }
                        }
                    }
                }
            });
            if had_capture {
                let _ = ReleaseCapture();
            }
            if let Some((entries, main_hwnd, msg)) = finished_drag {
                persist_tray_order(&entries, main_hwnd, msg);
                return LRESULT(0);
            }
            if let Some((entry, rc)) = clicked {
                hide_tray_window(hwnd, false);
                activate_tray_entry_with_ctx(&entry, hwnd, Some(rc));
            }
            return LRESULT(0);
        }
        WM_RBUTTONUP => {
            tooltip::hide();
            let px = loword(lparam.0 as usize) as f32;
            let py = hiword(lparam.0 as usize) as f32;
            let mut target_ctx: Option<(usize, TrayEntry, usize, HWND, u32, RECT)> = None;
            let mut had_capture = false;
            TRAY_STATE.with(|cell| {
                if let Ok(mut b) = cell.try_borrow_mut() {
                    if let Some(st) = b.as_mut() {
                        had_capture = st.pressed_idx.is_some() || st.dragging_idx.is_some();
                        st.pressed_idx = None;
                        st.dragging_idx = None;
                        let sc = st.scale();
                        if let Some(idx) = st.hit_test(px / sc, py / sc) {
                            if let Some(entry) = st.entries.get(idx).cloned() {
                                let cell_rc = st.cell_rect(idx);
                                let screen_rc = RECT {
                                    left: st.win_x + (cell_rc.left * sc).round() as i32,
                                    top: st.win_y + (cell_rc.top * sc).round() as i32,
                                    right: st.win_x + (cell_rc.right * sc).round() as i32,
                                    bottom: st.win_y + (cell_rc.bottom * sc).round() as i32,
                                };
                                target_ctx = Some((
                                    idx,
                                    entry,
                                    st.entries.len(),
                                    st.main_hwnd,
                                    st.order_saved_msg,
                                    screen_rc,
                                ));
                            }
                        }
                    }
                }
            });
            if had_capture {
                let _ = ReleaseCapture();
            }

            if let Some((idx, entry, total, main_hwnd, order_msg, screen_rc)) = target_ctx {
                // Shift + Right-Click opens TinyBar's management menu (pin/reorder/kill);
                // normal Right-Click opens the application's authentic original native menu.
                let shift_held = (GetAsyncKeyState(VK_SHIFT.0 as i32) as u16 & 0x8000) != 0;
                if !shift_held && try_open_native_tray_menu(hwnd, &entry, Some(screen_rc), true) {
                    return LRESULT(0);
                }

                // Hybrid step 2: reliable TinyBar context menu fallback
                let cfg_now = Config::load();
                let has_custom_order = !cfg_now.tray_order.is_empty();
                let lower_exe = entry.exe_path.to_lowercase();
                let is_pinned_bar = cfg_now
                    .pinned_tray
                    .iter()
                    .any(|p| p.to_lowercase() == lower_exe);
                TRAY_STATE.with(|cell| {
                    if let Ok(mut b) = cell.try_borrow_mut() {
                        if let Some(st) = b.as_mut() {
                            st.menu_open = true;
                        }
                    }
                });

                let action = show_tray_context_menu(
                    hwnd,
                    &entry,
                    idx,
                    total,
                    has_custom_order,
                    is_pinned_bar,
                );

                TRAY_STATE.with(|cell| {
                    if let Ok(mut b) = cell.try_borrow_mut() {
                        if let Some(st) = b.as_mut() {
                            st.menu_open = false;
                        }
                    }
                });

                match action {
                    TrayMenuAction::None => {
                        // If the user dismissed the fallback menu by clicking outside onto another app,
                        // TinyTray lost activation while menu_open was true; dismiss it now instead of stranding it.
                        if GetForegroundWindow() != hwnd {
                            hide_tray_window(hwnd, true);
                        }
                    }
                    TrayMenuAction::Open => {
                        hide_tray_window(hwnd, false);
                        activate_tray_entry_with_ctx(&entry, hwnd, Some(screen_rc));
                    }
                    TrayMenuAction::OpenFolder => {
                        hide_tray_window(hwnd, false);
                        open_file_location(&entry.exe_path);
                    }
                    TrayMenuAction::TogglePinBar => {
                        toggle_pin_tray_on_bar(&entry.exe_path, main_hwnd, order_msg);
                        let mut resize_cmd: Option<(i32, i32, i32, i32)> = None;
                        let mut should_hide = false;
                        TRAY_STATE.with(|cell| {
                            if let Ok(mut b) = cell.try_borrow_mut() {
                                if let Some(st) = b.as_mut() {
                                    let target_lower = entry.exe_path.to_lowercase();
                                    st.entries
                                        .retain(|e| e.exe_path.to_lowercase() != target_lower);
                                    st.hovered = None;
                                    let count = st.entries.len();
                                    if count == 0 {
                                        should_hide = true;
                                    } else {
                                        let grid_cols = if count > 24 {
                                            6
                                        } else if count > 16 {
                                            5
                                        } else {
                                            TRAY_COLS
                                        };
                                        st.cols = grid_cols;
                                        let cols = count.min(grid_cols);
                                        let rows = count.div_ceil(grid_cols);
                                        let dip_w = cols as f32 * CELL_SZ + PAD * 2.0;
                                        let dip_h = rows as f32 * CELL_SZ + PAD * 2.0;
                                        let sc = st.scale();
                                        let px_w = (dip_w * sc).round() as i32;
                                        let px_h = (dip_h * sc).round() as i32;
                                        let old_bottom = st.win_y + (st.dip_h * sc).round() as i32;
                                        let old_center_x =
                                            st.win_x + (st.dip_w * sc).round() as i32 / 2;
                                        let mon = taskbar_native::monitor_rect_at(
                                            old_center_x,
                                            old_bottom,
                                        );
                                        let nx = (old_center_x - px_w / 2).clamp(
                                            mon.left + 10,
                                            (mon.right - px_w - 10).max(mon.left + 10),
                                        );
                                        let ny = (old_bottom - px_h).clamp(
                                            mon.top + 10,
                                            (mon.bottom - px_h - 10).max(mon.top + 10),
                                        );
                                        st.dip_w = dip_w;
                                        st.dip_h = dip_h;
                                        st.px_w = px_w.max(1) as u32;
                                        st.px_h = px_h.max(1) as u32;
                                        st.win_x = nx;
                                        st.win_y = ny;
                                        let _ = st.rt.Resize(&D2D_SIZE_U {
                                            width: st.px_w,
                                            height: st.px_h,
                                        });
                                        resize_cmd = Some((nx, ny, px_w, px_h));
                                        st.request_paint();
                                    }
                                }
                            }
                        });
                        if should_hide {
                            hide_tray_window(hwnd, false);
                        } else if let Some((nx, ny, pw, ph)) = resize_cmd {
                            let _ = SetWindowPos(
                                hwnd,
                                HWND_TOPMOST,
                                nx,
                                ny,
                                pw,
                                ph,
                                SWP_NOACTIVATE,
                            );
                        }
                    }
                    TrayMenuAction::MoveFirst => {
                        let mut to_save = None;
                        TRAY_STATE.with(|cell| {
                            if let Ok(mut b) = cell.try_borrow_mut() {
                                if let Some(st) = b.as_mut() {
                                    if idx > 0 && idx < st.entries.len() {
                                        let item = st.entries.remove(idx);
                                        st.entries.insert(0, item);
                                        st.hovered = Some(0);
                                        to_save = Some(st.entries.clone());
                                        st.request_paint();
                                    }
                                }
                            }
                        });
                        if let Some(entries) = to_save {
                            persist_tray_order(&entries, main_hwnd, order_msg);
                        }
                    }
                    TrayMenuAction::MoveLast => {
                        let mut to_save = None;
                        TRAY_STATE.with(|cell| {
                            if let Ok(mut b) = cell.try_borrow_mut() {
                                if let Some(st) = b.as_mut() {
                                    if idx + 1 < st.entries.len() {
                                        let item = st.entries.remove(idx);
                                        st.entries.push(item);
                                        st.hovered = Some(st.entries.len() - 1);
                                        to_save = Some(st.entries.clone());
                                        st.request_paint();
                                    }
                                }
                            }
                        });
                        if let Some(entries) = to_save {
                            persist_tray_order(&entries, main_hwnd, order_msg);
                        }
                    }
                    TrayMenuAction::ResetOrder => {
                        clear_tray_order(main_hwnd, order_msg);
                        TRAY_STATE.with(|cell| {
                            if let Ok(mut b) = cell.try_borrow_mut() {
                                if let Some(st) = b.as_mut() {
                                    sort_tray_entries(&mut st.entries, &[]);
                                    st.hovered = None;
                                    st.request_paint();
                                }
                            }
                        });
                    }
                    TrayMenuAction::CloseWindow => {
                        hide_tray_window(hwnd, false);
                        close_tray_entry_windows(entry.pid);
                    }
                    TrayMenuAction::KillProcess => {
                        terminate_tray_entry(entry.pid);
                        hide_tray_window(hwnd, false);
                    }
                }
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
            let _ = DestroyWindow(hwnd);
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
            let _ = DestroyWindow(hwnd);
            return;
        };
        let _ = badge_fmt.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_CENTER);
        let _ = badge_fmt.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER);

        TRAY_STATE.with(|cell| {
            *cell.borrow_mut() = Some(TrayFlyoutState {
                hwnd,
                main_hwnd: HWND::default(),
                order_saved_msg: 0,
                dpi,
                material,
                accent: AccentPreset::Windows,
                glass_opacity,
                dark,
                d2d,
                _dwrite: dwrite,
                rt,
                px_w: 180,
                px_h: 100,
                tooltip_fmt,
                badge_fmt,
                cols: TRAY_COLS,
                entries: Vec::new(),
                bitmaps: HashMap::new(),
                hovered: None,
                tracking_mouse: false,
                menu_open: false,
                opening: false,
                programmatic_hide: false,
                pressed_idx: None,
                press_pt: (0.0, 0.0),
                dragging_idx: None,
                drag_pos: (0.0, 0.0),
                win_x: 0,
                win_y: 0,
                dip_w: 180.0,
                dip_h: 100.0,
                anim_start: Instant::now(),
                last_anim_tick: Instant::now(),
                anim_running: false,
                hover_x: 0.0,
                hover_y: 0.0,
                hover_alpha: 0.0,
                hover_init: false,
                slide_px: 10,
                last_deactivated: None,
            });
        });
    }
}

pub fn hide() {
    let mut hide_hwnd: Option<HWND> = None;
    let mut had_capture = false;
    TRAY_STATE.with(|cell| {
        if let Ok(mut b) = cell.try_borrow_mut() {
            if let Some(st) = b.as_mut() {
                had_capture = st.pressed_idx.is_some() || st.dragging_idx.is_some();
                st.last_deactivated = None;
                st.pressed_idx = None;
                st.dragging_idx = None;
                unsafe {
                    let _ = KillTimer(st.hwnd, TIMER_TRAY_ANIM);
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
            hide_tray_window(h, false);
        }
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

pub fn sync_theme(material: BackdropMaterial, accent: AccentPreset, glass_opacity: u8, dark: bool) {
    TRAY_STATE.with(|cell| {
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

fn split_pinned_tray_entries(all: &[TrayEntry], pinned_tray: &[String]) -> (Vec<TrayEntry>, usize) {
    // Deduplicate pinned paths (case-insensitively) preserving order so duplicate config entries
    // never render duplicate pinned icons on the bar.
    let mut pinned_lower: Vec<String> = Vec::with_capacity(pinned_tray.len());
    for p in pinned_tray {
        let lower = p.to_lowercase();
        if !lower.is_empty() && !pinned_lower.contains(&lower) {
            pinned_lower.push(lower);
        }
    }
    let mut pinned_out = Vec::new();
    for lower in &pinned_lower {
        if let Some(e) = all.iter().find(|x| x.exe_path.to_lowercase() == *lower) {
            pinned_out.push(e.clone());
        }
    }
    let unpinned_count = all
        .iter()
        .filter(|e| {
            let el = e.exe_path.to_lowercase();
            !pinned_lower.iter().any(|p| p == &el)
        })
        .count();
    (pinned_out, unpinned_count)
}

/// Single-pass snapshot returning pinned taskbar tray entries and the count of remaining
/// unpinned background tray apps (avoids 2× EnumProcesses + redundant config.toml reads).
pub fn collect_pinned_and_unpinned_count(
    pinned_tray: &[String],
    tray_order: &[String],
) -> (Vec<TrayEntry>, usize) {
    let mut all = collect_tray_entries_raw();
    sort_tray_entries(&mut all, tray_order);
    if let Ok(mut g) = CACHED_TRAY_ENTRIES.lock() {
        *g = all.clone();
    }
    split_pinned_tray_entries(&all, pinned_tray)
}

/// Asynchronously pre-warms the tray entry and decoded icon caches on a one-shot background
/// STA thread (exits immediately when done, maintaining 0% idle CPU).
pub fn prewarm() {
    if TRAY_PREWARM_IN_FLIGHT.swap(true, Ordering::AcqRel) {
        return;
    }
    std::thread::spawn(|| unsafe {
        let hr = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let all = collect_tray_entries();
        if let Ok(mut g) = CACHED_TRAY_ENTRIES.lock() {
            *g = all.clone();
        }
        cache_tray_icons_for_entries(&all);
        if hr.is_ok() {
            CoUninitialize();
        }
        TRAY_PREWARM_IN_FLIGHT.store(false, Ordering::Release);
    });
}

fn spawn_tray_refresh(hwnd: HWND) {
    if TRAY_SCAN_IN_FLIGHT.swap(true, Ordering::AcqRel) {
        return;
    }
    let raw = hwnd.0 as isize;
    std::thread::spawn(move || unsafe {
        let hr = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let all = collect_tray_entries();
        cache_tray_icons_for_entries(&all);
        if let Ok(mut g) = CACHED_TRAY_ENTRIES.lock() {
            *g = all.clone();
        }
        let pinned_lower: Vec<String> = Config::load()
            .pinned_tray
            .into_iter()
            .map(|p| p.to_lowercase())
            .collect();
        let filtered: Vec<TrayEntry> = all
            .into_iter()
            .filter(|e| {
                let el = e.exe_path.to_lowercase();
                !pinned_lower.iter().any(|p| p == &el)
            })
            .collect();
        if let Ok(mut g) = PENDING_TRAY_ENTRIES.lock() {
            *g = Some(filtered);
        }
        let _ = PostMessageW(
            HWND(raw as *mut std::ffi::c_void),
            WM_TRAY_READY,
            WPARAM(0),
            LPARAM(0),
        );
        if hr.is_ok() {
            CoUninitialize();
        }
        TRAY_SCAN_IN_FLIGHT.store(false, Ordering::Release);
    });
}

pub fn activate_tray_entry_pub(owner_hwnd: HWND, entry: &TrayEntry, icon_rect: Option<RECT>) {
    activate_tray_entry_with_ctx(entry, owner_hwnd, icon_rect);
}

fn toggle_pin_tray_on_bar(exe_path: &str, main_hwnd: HWND, msg: u32) {
    let lower = exe_path.to_lowercase();
    if lower.is_empty() {
        return;
    }
    let mut cfg = Config::load();
    if let Some(pos) = cfg
        .pinned_tray
        .iter()
        .position(|p| p.to_lowercase() == lower)
    {
        cfg.pinned_tray.remove(pos);
    } else {
        cfg.pinned_tray.push(lower);
    }
    let _ = cfg.save();
    if !main_hwnd.is_invalid() && msg != 0 {
        unsafe {
            let _ = PostMessageW(main_hwnd, msg, WPARAM(0), LPARAM(0));
        }
    }
}

/// Opens the original native right-click menu for a tray icon pinned directly on the main bar
/// (Shift + Right-Click or automatic fallback opens TinyBar's pin/manage menu).
pub fn open_pinned_tray_menu(
    owner_hwnd: HWND,
    entry: &TrayEntry,
    msg: u32,
    icon_rect: Option<RECT>,
) {
    let shift_held = unsafe { (GetAsyncKeyState(VK_SHIFT.0 as i32) as u16 & 0x8000) != 0 };
    if !shift_held && try_open_native_tray_menu(owner_hwnd, entry, icon_rect, false) {
        return;
    }
    let action = show_tray_context_menu(owner_hwnd, entry, 0, 1, false, true);
    match action {
        TrayMenuAction::Open => activate_tray_entry(entry),
        TrayMenuAction::OpenFolder => open_file_location(&entry.exe_path),
        TrayMenuAction::TogglePinBar => toggle_pin_tray_on_bar(&entry.exe_path, owner_hwnd, msg),
        TrayMenuAction::CloseWindow => close_tray_entry_windows(entry.pid),
        TrayMenuAction::KillProcess => terminate_tray_entry(entry.pid),
        _ => {}
    }
}

/// Toggles the glass System Tray icon grid flyout with hover tooltips right above `^`.
#[allow(clippy::too_many_arguments)]
pub fn toggle_system_tray(
    main_hwnd: HWND,
    order_saved_msg: u32,
    anchor_x: i32,
    bar_top_y: i32,
    material: BackdropMaterial,
    accent: AccentPreset,
    glass_opacity: u8,
    dark: bool,
) {
    ensure_initialized(material, glass_opacity, dark);

    let mut hide_hwnd: Option<HWND> = None;
    let show_params: Option<(HWND, i32, i32, i32, i32)> = TRAY_STATE.with(|cell| {
        let Ok(mut b) = cell.try_borrow_mut() else {
            return None;
        };
        let st = b.as_mut()?;
        st.main_hwnd = main_hwnd;
        st.order_saved_msg = order_saved_msg;
        unsafe {
            if IsWindowVisible(st.hwnd).as_bool() {
                st.last_deactivated = None;
                let _ = KillTimer(st.hwnd, TIMER_TRAY_ANIM);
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

            let pinned_lower: Vec<String> = Config::load()
                .pinned_tray
                .into_iter()
                .map(|p| p.to_lowercase())
                .collect();
            let cached_empty = CACHED_TRAY_ENTRIES
                .lock()
                .map(|g| g.is_empty())
                .unwrap_or(true);
            if cached_empty {
                let fresh = collect_tray_entries();
                if let Ok(mut g) = CACHED_TRAY_ENTRIES.lock() {
                    *g = fresh;
                }
            }
            if let Ok(cached) = CACHED_TRAY_ENTRIES.lock() {
                st.entries = cached
                    .iter()
                    .filter(|e| {
                        let el = e.exe_path.to_lowercase();
                        !pinned_lower.iter().any(|p| p == &el)
                    })
                    .cloned()
                    .collect();
            }
            // Prune stale bitmaps for apps that exited and hydrate any pre-warmed icons before showing
            let active_paths: HashSet<&str> =
                st.entries.iter().map(|e| e.exe_path.as_str()).collect();
            st.bitmaps
                .retain(|k, _| active_paths.contains(k.as_str()));
            for entry in &st.entries {
                if !entry.exe_path.is_empty() && !st.bitmaps.contains_key(&entry.exe_path) {
                    if let Some(cached_rgba) = get_cached_tray_icon(&entry.exe_path) {
                        let bmp = cached_rgba.and_then(|rgba| rgba.to_d2d_bitmap(&st.rt));
                        st.bitmaps.insert(entry.exe_path.clone(), bmp);
                    }
                }
            }
            st.hovered = None;
            st.pressed_idx = None;
            st.dragging_idx = None;
            st.tracking_mouse = false;
            st.menu_open = false;
            let theme_changed =
                st.material != material || st.dark != dark || st.glass_opacity != glass_opacity;
            st.material = material;
            st.accent = accent;
            st.glass_opacity = glass_opacity;
            st.dark = dark;

            let dpi = taskbar_native::monitor_dpi_at(anchor_x, bar_top_y);
            let scale = dpi / 96.0;
            st.sync_grid_geometry(dpi);
            let px_w = st.px_w as i32;
            let px_h = st.px_h as i32;

            if theme_changed {
                backdrop::apply_backdrop(st.hwnd, material, BarMode::Floating, dark, glass_opacity);
            }

            let mon = taskbar_native::monitor_rect_at(anchor_x, bar_top_y);
            let gap = (10.0 * scale).round() as i32;
            let anim_on = crate::system_info::animations_enabled();
            let slide_px = if anim_on {
                (24.0 * scale).round() as i32
            } else {
                0
            };
            let x = (anchor_x - px_w / 2)
                .clamp(mon.left + 10, (mon.right - px_w - 10).max(mon.left + 10));
            let y = (bar_top_y - px_h - gap)
                .clamp(mon.top + 10, (mon.bottom - px_h - 10).max(mon.top + 10));
            st.win_x = x;
            st.win_y = y;
            st.slide_px = slide_px;
            st.anim_start = Instant::now();
            st.last_anim_tick = Instant::now();
            st.anim_running = slide_px > 0;
            st.hover_alpha = 0.0;
            st.hover_init = false;
            st.opening = true;

            Some((st.hwnd, x, y + slide_px, px_w, px_h))
        }
    });

    if let Some(h) = hide_hwnd {
        unsafe {
            hide_tray_window(h, false);
        }
        return;
    }

    if let Some((hwnd, x, y, px_w, px_h)) = show_params {
        unsafe {
            let _ = SetWindowPos(hwnd, HWND_TOPMOST, x, y, px_w, px_h, SWP_SHOWWINDOW);
            let _ = ShowWindow(hwnd, SW_SHOW);
            taskbar_native::activate_popup(hwnd);
            TRAY_STATE.with(|cell| {
                if let Ok(mut b) = cell.try_borrow_mut() {
                    if let Some(st) = b.as_mut() {
                        st.opening = false;
                    }
                }
            });
            if crate::system_info::animations_enabled() {
                SetTimer(hwnd, TIMER_TRAY_ANIM, 16, None);
            }
            let _ = InvalidateRect(hwnd, None, false);
            let _ = UpdateWindow(hwnd);
            spawn_tray_refresh(hwnd);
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

    #[test]
    fn test_sort_and_merge_tray_order() {
        let mut entries = vec![
            TrayEntry {
                name: "Alpha".into(),
                exe_path: "C:\\a.exe".into(),
                pid: 1,
                native_hwnd: 0,
                native_uid: 0,
            },
            TrayEntry {
                name: "Beta".into(),
                exe_path: "C:\\b.exe".into(),
                pid: 2,
                native_hwnd: 0,
                native_uid: 0,
            },
            TrayEntry {
                name: "Gamma".into(),
                exe_path: "C:\\c.exe".into(),
                pid: 3,
                native_hwnd: 0,
                native_uid: 0,
            },
        ];
        let saved = vec!["c:\\c.exe".to_string(), "c:\\a.exe".to_string()];
        sort_tray_entries(&mut entries, &saved);
        assert_eq!(entries[0].name, "Gamma");
        assert_eq!(entries[1].name, "Alpha");
        assert_eq!(entries[2].name, "Beta");

        let merged = merge_tray_order(&["c:\\closed.exe".to_string(), "c:\\a.exe".to_string()], &entries);
        assert_eq!(
            merged,
            vec![
                "c:\\c.exe".to_string(),
                "c:\\a.exe".to_string(),
                "c:\\b.exe".to_string(),
                "c:\\closed.exe".to_string(),
            ]
        );
    }

    #[test]
    fn test_nearest_cell_index() {
        assert_eq!(nearest_cell_index(PAD + 5.0, PAD + 5.0, 6, TRAY_COLS), 0);
        assert_eq!(
            nearest_cell_index(PAD + CELL_SZ + 5.0, PAD + 5.0, 6, TRAY_COLS),
            1
        );
        assert_eq!(
            nearest_cell_index(PAD + 5.0, PAD + CELL_SZ + 5.0, 6, TRAY_COLS),
            4
        );
        assert_eq!(nearest_cell_index(999.0, 999.0, 6, TRAY_COLS), 5);
        assert_eq!(
            nearest_cell_index(PAD + 5.0, PAD + CELL_SZ + 5.0, 20, 5),
            5
        );
    }

    #[test]
    fn test_parse_shell_tray_data_v4_and_guid() {
        let mut buf = vec![0u8; 964];
        buf[0..4].copy_from_slice(&SHELLTRAY_MAGIC.to_le_bytes());
        buf[4..8].copy_from_slice(&NIM_ADD.to_le_bytes());
        buf[8..12].copy_from_slice(&956u32.to_le_bytes());
        buf[12..16].copy_from_slice(&0x002F_06BA_i32.to_le_bytes());
        buf[16..20].copy_from_slice(&1u32.to_le_bytes());
        let flags = NIF_MESSAGE | NIF_TIP | NIF_STATE | NIF_GUID;
        buf[20..24].copy_from_slice(&flags.to_le_bytes());
        buf[24..28].copy_from_slice(&0x0403u32.to_le_bytes());
        for (i, u) in "Terminal\0".encode_utf16().enumerate() {
            buf[32 + i * 2..32 + i * 2 + 2].copy_from_slice(&u.to_le_bytes());
        }
        // NIS_HIDDEN masked and set to 0 (visible)
        buf[288..292].copy_from_slice(&0u32.to_le_bytes());
        buf[292..296].copy_from_slice(&NIS_HIDDEN.to_le_bytes());
        buf[808..812].copy_from_slice(&4u32.to_le_bytes());
        let guid = [1u8, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16];
        buf[944..960].copy_from_slice(&guid);

        let parsed = parse_shell_tray_data(&buf).expect("valid SHELLTRAYDATA");
        assert_eq!(parsed.nim_msg, NIM_ADD);
        assert_eq!(parsed.target_hwnd, 0x002F_06BA);
        assert_eq!(parsed.uid, 1);
        assert_eq!(parsed.callback_msg, 0x0403);
        assert_eq!(parsed.tip.as_deref(), Some("Terminal"));
        assert_eq!(parsed.hidden_update, Some(false));
        assert_eq!(parsed.timeout_or_version, Some(4));
        assert_eq!(parsed.guid, Some(guid));

        // Corrupt magic or short buffer must be rejected safely
        assert!(parse_shell_tray_data(&buf[..16]).is_none());
        buf[0] ^= 0xFF;
        assert!(parse_shell_tray_data(&buf).is_none());
    }

    #[test]
    fn test_parse_rect_query_and_pack_lresult() {
        let mut buf = vec![0u8; 40];
        buf[0..4].copy_from_slice(&SHELLTRAY_MAGIC.to_le_bytes());
        buf[4..8].copy_from_slice(&RECT_QUERY_POS.to_le_bytes());
        buf[8..12].copy_from_slice(&32u32.to_le_bytes());
        buf[16..20].copy_from_slice(&0x0012_3456_i32.to_le_bytes());
        buf[20..24].copy_from_slice(&7u32.to_le_bytes());
        let guid = [0xAA; 16];
        buf[24..40].copy_from_slice(&guid);

        let q = parse_rect_query(&buf).expect("valid rect query");
        assert_eq!(q.query_type, RECT_QUERY_POS);
        assert_eq!(q.target_hwnd, 0x0012_3456);
        assert_eq!(q.uid, 7);
        assert_eq!(q.guid, Some(guid));

        let rc = RECT {
            left: -200,
            top: 400,
            right: -168,
            bottom: 432,
        };
        // Empirically verified Windows 11 protocol: dwMessage 1 = (left, top), dwMessage 2 = (width, height)
        assert_eq!(RECT_QUERY_POS, 1);
        assert_eq!(RECT_QUERY_SIZE, 2);
        let pos_res = pack_rect_lresult(1, rc).unwrap().0 as usize;
        assert_eq!(loword(pos_res), -200);
        assert_eq!(hiword(pos_res), 400);

        let sz_res = pack_rect_lresult(2, rc).unwrap().0 as usize;
        assert_eq!(loword(sz_res), 32);
        assert_eq!(hiword(sz_res), 32);
        assert!(pack_rect_lresult(99, rc).is_none());
    }

    #[test]
    fn test_build_tray_lclick_messages_all_versions() {
        let v0 = build_tray_lclick_messages(42, 0, 500, 900);
        assert_eq!(v0.len(), 2);
        assert_eq!(v0[0], (WPARAM(42), LPARAM(WM_LBUTTONDOWN as isize)));
        assert_eq!(v0[1], (WPARAM(42), LPARAM(WM_LBUTTONUP as isize)));

        let v3 = build_tray_lclick_messages(42, 3, 500, 900);
        assert_eq!(v3.len(), 3);
        assert_eq!(v3[2], (WPARAM(42), LPARAM(NIN_SELECT as isize)));

        let v4 = build_tray_lclick_messages(7, 4, -120, 820);
        assert_eq!(v4.len(), 3);
        assert_eq!(loword(v4[2].0 .0), -120);
        assert_eq!(hiword(v4[2].0 .0), 820);
        assert_eq!((v4[2].1 .0 & 0xFFFF) as u32, NIN_SELECT);
        assert_eq!(((v4[2].1 .0 >> 16) & 0xFFFF) as u32, 7);
    }

    #[test]
    fn test_build_tray_rclick_messages_all_versions() {
        let v0 = build_tray_rclick_messages(42, 0, 500, 900);
        assert_eq!(v0.len(), 2);
        assert_eq!(v0[0], (WPARAM(42), LPARAM(WM_RBUTTONDOWN as isize)));
        assert_eq!(v0[1], (WPARAM(42), LPARAM(WM_RBUTTONUP as isize)));

        let v3 = build_tray_rclick_messages(42, 3, 500, 900);
        assert_eq!(v3.len(), 3);
        assert_eq!(v3[2], (WPARAM(42), LPARAM(WM_CONTEXTMENU as isize)));

        let v4 = build_tray_rclick_messages(7, 4, -120, 820);
        assert_eq!(v4.len(), 3);
        assert_eq!(loword(v4[2].0 .0), -120);
        assert_eq!(hiword(v4[2].0 .0), 820);
        assert_eq!((v4[2].1 .0 & 0xFFFF) as u32, WM_CONTEXTMENU);
        assert_eq!(((v4[2].1 .0 >> 16) & 0xFFFF) as u32, 7);
    }

    #[test]
    fn test_apply_parsed_tray_data_lifecycle() {
        let test_hwnd: isize = 0x7FFF_1234;
        let add = ParsedShellTrayData {
            nim_msg: NIM_ADD,
            target_hwnd: test_hwnd,
            uid: 99,
            flags: NIF_MESSAGE | NIF_TIP,
            callback_msg: 0x8001,
            tip: Some("FxSound".into()),
            hidden_update: None,
            timeout_or_version: Some(0),
            guid: None,
        };
        assert!(apply_parsed_tray_data(&add, 5555, "C:\\FxSound.exe".into()));

        let set_ver = ParsedShellTrayData {
            nim_msg: NIM_SETVERSION,
            target_hwnd: test_hwnd,
            uid: 99,
            flags: 0,
            callback_msg: 0,
            tip: None,
            hidden_update: None,
            timeout_or_version: Some(4),
            guid: None,
        };
        assert!(!apply_parsed_tray_data(&set_ver, 5555, String::new()));

        // NIM_MODIFY updating tip must preserve callback_msg and version = 4
        let modify = ParsedShellTrayData {
            nim_msg: NIM_MODIFY,
            target_hwnd: test_hwnd,
            uid: 99,
            flags: NIF_TIP | NIF_INFO,
            callback_msg: 0,
            tip: Some("FxSound Pro".into()),
            hidden_update: None,
            timeout_or_version: Some(10_000),
            guid: None,
        };
        assert!(!apply_parsed_tray_data(&modify, 5555, String::new()));

        {
            let store = native_icons_store().lock().unwrap();
            let ic = store
                .iter()
                .find(|i| i.target_hwnd == test_hwnd && i.uid == 99)
                .expect("icon stored");
            assert_eq!(ic.callback_msg, 0x8001);
            assert_eq!(ic.version, 4);
            assert_eq!(ic.tip, "FxSound Pro");
            assert!(!ic.hidden);
        }

        // Flipping NIS_HIDDEN via NIM_MODIFY must report change = true; repeating same state = false
        let hide_mod = ParsedShellTrayData {
            nim_msg: NIM_MODIFY,
            target_hwnd: test_hwnd,
            uid: 99,
            flags: NIF_STATE,
            callback_msg: 0,
            tip: None,
            hidden_update: Some(true),
            timeout_or_version: None,
            guid: None,
        };
        assert!(apply_parsed_tray_data(&hide_mod, 5555, String::new()));
        assert!(!apply_parsed_tray_data(&hide_mod, 5555, String::new()));

        let del = ParsedShellTrayData {
            nim_msg: NIM_DELETE,
            target_hwnd: test_hwnd,
            uid: 99,
            flags: 0,
            callback_msg: 0,
            tip: None,
            hidden_update: None,
            timeout_or_version: None,
            guid: None,
        };
        assert!(apply_parsed_tray_data(&del, 5555, String::new()));
        // NIM_DELETE must mark the exe deleted so NotifyIconSettings never resurrects it,
        // and a subsequent NIM_ADD must clear that deleted marker.
        assert!(deleted_tray_exes()
            .lock()
            .unwrap()
            .contains("c:\\fxsound.exe"));
        assert!(apply_parsed_tray_data(&add, 5555, "C:\\FxSound.exe".into()));
        assert!(!deleted_tray_exes()
            .lock()
            .unwrap()
            .contains("c:\\fxsound.exe"));
        assert!(apply_parsed_tray_data(&del, 5555, String::new()));
        deleted_tray_exes().lock().unwrap().remove("c:\\fxsound.exe");
    }

    #[test]
    fn test_split_pinned_tray_entries_deduplicates_case_insensitively() {
        let all = vec![
            TrayEntry {
                name: "Discord".into(),
                exe_path: r"C:\Users\José\Discord.exe".into(),
                pid: 10,
                native_hwnd: 0,
                native_uid: 0,
            },
            TrayEntry {
                name: "Spotify".into(),
                exe_path: r"C:\Apps\Spotify.exe".into(),
                pid: 20,
                native_hwnd: 0,
                native_uid: 0,
            },
        ];
        let pinned_cfg = vec![
            r"C:\Users\José\Discord.exe".to_string(),
            r"c:\users\josé\discord.exe".to_string(),
            "".to_string(),
        ];
        let (pinned, unpinned_cnt) = split_pinned_tray_entries(&all, &pinned_cfg);
        assert_eq!(pinned.len(), 1);
        assert_eq!(pinned[0].name, "Discord");
        assert_eq!(unpinned_cnt, 1);
    }

    #[test]
    fn test_compute_grid_dimensions_empty_and_populated() {
        assert_eq!(compute_grid_dimensions(0), (4, 210.0, 52.0));
        // 8 icons -> 4 cols x 2 rows = 148 x 80 DIP
        let (cols, w, h) = compute_grid_dimensions(8);
        assert_eq!(cols, 4);
        assert_eq!(w, 4.0 * CELL_SZ + PAD * 2.0);
        assert_eq!(h, 2.0 * CELL_SZ + PAD * 2.0);
        // 18 icons -> 5 cols x 4 rows
        let (cols18, _, _) = compute_grid_dimensions(18);
        assert_eq!(cols18, 5);
        // 25 icons -> 6 cols x 5 rows
        let (cols25, _, _) = compute_grid_dimensions(25);
        assert_eq!(cols25, 6);
    }

    #[test]
    fn test_cached_tray_icon_store_case_insensitive() {
        let path_upper = r"C:\TestApps\__TinyBarTestIcon__.exe";
        let path_lower = r"c:\testapps\__tinybartesticon__.exe";
        let sample = IconRgba {
            width: 2,
            height: 2,
            bgra: vec![255; 16],
        };
        store_cached_tray_icon(path_upper, Some(sample));
        let got = get_cached_tray_icon(path_lower)
            .expect("entry present")
            .expect("icon Some");
        assert_eq!(got.width, 2);
        assert_eq!(got.height, 2);
        assert_eq!(got.bgra.len(), 16);
        if let Ok(mut g) = cached_tray_icons().lock() {
            g.remove(path_lower);
        }
    }
}
