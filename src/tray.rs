use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::mem::size_of;
use std::os::windows::ffi::OsStrExt;
use std::path::Path;
use std::time::Instant;

use windows::core::{w, PCWSTR, PWSTR};
use windows::Win32::Foundation::{BOOL, CloseHandle, HWND, LPARAM, LRESULT, POINT, WPARAM};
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
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;
use windows::Win32::Graphics::Gdi::{InvalidateRect, ValidateRect};
use windows::Win32::System::Com::{CoCreateInstance, CLSCTX_INPROC_SERVER};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::ProcessStatus::EnumProcesses;
use windows::Win32::System::Registry::{
    RegCloseKey, RegEnumKeyExW, RegOpenKeyExW, RegQueryValueExW, HKEY, HKEY_CURRENT_USER, KEY_READ,
};
use windows::Win32::System::Threading::{
    OpenProcess, QueryFullProcessImageNameW, TerminateProcess, PROCESS_NAME_WIN32,
    PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_TERMINATE,
};
use windows::Win32::UI::Accessibility::{
    CUIAutomation, IUIAutomation, TreeScope_Descendants, UIA_ButtonControlTypeId,
};
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    ReleaseCapture, SendInput, SetCapture, TrackMouseEvent, INPUT, INPUT_0, INPUT_MOUSE,
    MOUSEEVENTF_RIGHTDOWN, MOUSEEVENTF_RIGHTUP, MOUSEINPUT, TME_LEAVE, TRACKMOUSEEVENT, VK_ESCAPE,
};
use windows::Win32::UI::Shell::ShellExecuteW;
use windows::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CreatePopupMenu, CreateWindowExW, DefWindowProcW, DestroyMenu, DestroyWindow,
    EnumWindows, FindWindowW, GetCursorPos, GetWindowThreadProcessId, IsIconic,
    IsWindowVisible, KillTimer, LoadCursorW, PostMessageW, RegisterClassExW, SetCursorPos,
    SetForegroundWindow, SetTimer, SetWindowPos, ShowWindow, TrackPopupMenu, CS_HREDRAW,
    CS_VREDRAW, HWND_TOPMOST, IDC_ARROW, MF_SEPARATOR, MF_STRING, SWP_NOACTIVATE, SWP_NOSIZE, SWP_SHOWWINDOW, SW_HIDE, SW_RESTORE, SW_SHOW, TPM_BOTTOMALIGN,
    TPM_LEFTALIGN, TPM_NONOTIFY, TPM_RETURNCMD, WA_INACTIVE, WM_ACTIVATE, WM_CAPTURECHANGED,
    WM_CLOSE, WM_ERASEBKGND, WM_KEYDOWN, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEMOVE,
    WM_NCACTIVATE, WM_PAINT, WM_RBUTTONUP, WM_TIMER, WNDCLASSEXW, WS_EX_TOOLWINDOW, WS_EX_TOPMOST,
    WS_POPUP,
};

use crate::backdrop;
use crate::config::{AccentPreset, BackdropMaterial, BarMode, Config};
use crate::icons::extract_icon_from_path;
use crate::system_info::open_uri;
use crate::taskbar_native;
use crate::theme::{palette, rgba};
use crate::tooltip;

const WM_MOUSELEAVE: u32 = 0x02A3;
const TIMER_TRAY_ANIM: usize = 11;
const TRAY_COLS: usize = 4;
const CELL_SZ: f32 = 34.0;
const PAD: f32 = 6.0;
const DRAG_THRESHOLD_DIP: f32 = 5.0;

const ID_TRAY_OPEN: usize = 1001;
const ID_TRAY_OPEN_FOLDER: usize = 1002;
const ID_TRAY_MOVE_FIRST: usize = 1003;
const ID_TRAY_MOVE_LAST: usize = 1004;
const ID_TRAY_RESET_ORDER: usize = 1005;
const ID_TRAY_CLOSE_WIN: usize = 1006;
const ID_TRAY_KILL_PROC: usize = 1007;
const ID_TRAY_WIN_SETTINGS: usize = 1008;
const ID_TRAY_TOGGLE_PIN_BAR: usize = 1009;

#[derive(Clone)]
pub struct TrayEntry {
    pub name: String,
    pub exe_path: String,
    pub pid: u32,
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
    _d2d: ID2D1Factory,
    _dwrite: IDWriteFactory,
    rt: ID2D1HwndRenderTarget,
    tooltip_fmt: IDWriteTextFormat,
    badge_fmt: IDWriteTextFormat,
    cols: usize,
    entries: Vec<TrayEntry>,
    bitmaps: HashMap<String, Option<ID2D1Bitmap>>,
    hovered: Option<usize>,
    tracking_mouse: bool,
    menu_open: bool,
    pressed_idx: Option<usize>,
    press_pt: (f32, f32),
    dragging_idx: Option<usize>,
    drag_pos: (f32, f32),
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

fn nearest_cell_index(dip_x: f32, dip_y: f32, count: usize) -> usize {
    if count <= 1 {
        return 0;
    }
    let col = ((dip_x - PAD) / CELL_SZ)
        .floor()
        .clamp(0.0, (TRAY_COLS - 1) as f32) as usize;
    let row = ((dip_y - PAD) / CELL_SZ).floor().max(0.0) as usize;
    (row * TRAY_COLS + col).min(count - 1)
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

/// Hybrid Step 1: If Windows' native taskbar is visible, tries to locate the
/// matching tray button via UI Automation and send a real right-click to open
/// the application's native tray context menu.
fn try_open_native_tray_menu(entry: &TrayEntry) -> bool {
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

        for cls in [w!("Shell_TrayWnd"), w!("TopLevelWindowForOverflowXamlIsland")] {
            let Ok(root_hwnd) = FindWindowW(cls, None) else {
                continue;
            };
            if root_hwnd.is_invalid() || !IsWindowVisible(root_hwnd).as_bool() {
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
    WinTraySettings,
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

        let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
        let w_win = wide_z("Configuración de bandeja (Windows)…");
        let _ = AppendMenuW(menu, MF_STRING, ID_TRAY_WIN_SETTINGS, PCWSTR(w_win.as_ptr()));

        let mut pt = POINT::default();
        let _ = GetCursorPos(&mut pt);
        let _ = SetForegroundWindow(hwnd);

        let cmd = TrackPopupMenu(
            menu,
            TPM_LEFTALIGN | TPM_BOTTOMALIGN | TPM_RETURNCMD | TPM_NONOTIFY,
            pt.x,
            pt.y,
            0,
            hwnd,
            None,
        );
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
            ID_TRAY_WIN_SETTINGS => TrayMenuAction::WinTraySettings,
            _ => TrayMenuAction::None,
        }
    }
}

impl TrayFlyoutState {
    fn scale(&self) -> f32 {
        (self.dpi / 96.0).max(1.0)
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

        let (eff_mat, eff_op) = backdrop::popup_backdrop_params(self.material, self.glass_opacity);
        let pal = palette(self.accent, dark, eff_op);
        unsafe {
            self.rt.BeginDraw();

            if eff_mat == BackdropMaterial::Solid {
                self.rt.Clear(Some(&pal.solid_bg));
            } else if backdrop::should_clear_transparent(eff_mat) {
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

            let _ = self.rt.EndDraw(None, None);
        }
    }

    fn update_hover_tooltip(&self) {
        if let Some(idx) = self.hovered {
            if let Some(entry) = self.entries.get(idx) {
                let r = self.cell_rect(idx);
                let sc = self.scale();
                let cx = self.win_x + (((r.left + r.right) * 0.5) * sc).round() as i32;
                let cy = self.win_y + (r.top * sc).round() as i32;
                tooltip::show(
                    &entry.name,
                    cx,
                    cy,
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
                let keep_open = TRAY_STATE.with(|cell| {
                    if let Ok(mut b) = cell.try_borrow_mut() {
                        if let Some(st) = b.as_mut() {
                            if st.menu_open {
                                return true;
                            }
                            st.pressed_idx = None;
                            st.dragging_idx = None;
                        }
                    }
                    false
                });
                if !keep_open {
                    let _ = KillTimer(hwnd, TIMER_TRAY_ANIM);
                    tooltip::hide();
                    let _ = ShowWindow(hwnd, SW_HIDE);
                    TRAY_STATE.with(|cell| {
                        if let Ok(mut b) = cell.try_borrow_mut() {
                            if let Some(st) = b.as_mut() {
                                let _ = st.rt.Resize(&D2D_SIZE_U {
                                    width: 1,
                                    height: 1,
                                });
                            }
                        }
                    });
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
                let _ = ReleaseCapture();
                let _ = KillTimer(hwnd, TIMER_TRAY_ANIM);
                TRAY_STATE.with(|cell| {
                    if let Ok(mut b) = cell.try_borrow_mut() {
                        if let Some(st) = b.as_mut() {
                            st.pressed_idx = None;
                            st.dragging_idx = None;
                        }
                    }
                });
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
                                    tooltip::hide();
                                }
                            }
                            if let Some(cur_idx) = st.dragging_idx {
                                st.drag_pos = (dx, dy);
                                let target = nearest_cell_index(dx, dy, st.entries.len());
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
                        if st.dragging_idx.is_none() && st.hovered.is_some() {
                            st.hovered = None;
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
            let px = loword(lparam.0 as usize) as f32;
            let py = hiword(lparam.0 as usize) as f32;
            let mut clicked: Option<TrayEntry> = None;
            let mut finished_drag: Option<(Vec<TrayEntry>, HWND, u32)> = None;
            TRAY_STATE.with(|cell| {
                if let Ok(mut b) = cell.try_borrow_mut() {
                    if let Some(st) = b.as_mut() {
                        let was_dragging = st.dragging_idx.is_some();
                        st.pressed_idx = None;
                        st.dragging_idx = None;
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
                                clicked = st.entries.get(idx).cloned();
                            }
                        }
                    }
                }
            });
            if let Some((entries, main_hwnd, msg)) = finished_drag {
                persist_tray_order(&entries, main_hwnd, msg);
                return LRESULT(0);
            }
            if let Some(entry) = clicked {
                let _ = ShowWindow(hwnd, SW_HIDE);
                activate_tray_entry(&entry);
            }
            return LRESULT(0);
        }
        WM_RBUTTONUP => {
            tooltip::hide();
            let px = loword(lparam.0 as usize) as f32;
            let py = hiword(lparam.0 as usize) as f32;
            let mut target_ctx: Option<(usize, TrayEntry, usize, HWND, u32)> = None;
            TRAY_STATE.with(|cell| {
                if let Ok(mut b) = cell.try_borrow_mut() {
                    if let Some(st) = b.as_mut() {
                        st.pressed_idx = None;
                        st.dragging_idx = None;
                        let sc = st.scale();
                        if let Some(idx) = st.hit_test(px / sc, py / sc) {
                            if let Some(entry) = st.entries.get(idx).cloned() {
                                target_ctx = Some((
                                    idx,
                                    entry,
                                    st.entries.len(),
                                    st.main_hwnd,
                                    st.order_saved_msg,
                                ));
                            }
                        }
                    }
                }
            });

            if let Some((idx, entry, total, main_hwnd, order_msg)) = target_ctx {
                // Hybrid step 1: try triggering the app's native Windows tray menu
                if try_open_native_tray_menu(&entry) {
                    let _ = ShowWindow(hwnd, SW_HIDE);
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
                    TrayMenuAction::None => {}
                    TrayMenuAction::Open => {
                        let _ = ShowWindow(hwnd, SW_HIDE);
                        activate_tray_entry(&entry);
                    }
                    TrayMenuAction::OpenFolder => {
                        let _ = ShowWindow(hwnd, SW_HIDE);
                        open_file_location(&entry.exe_path);
                    }
                    TrayMenuAction::TogglePinBar => {
                        toggle_pin_tray_on_bar(&entry.exe_path, main_hwnd, order_msg);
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
                        let _ = ShowWindow(hwnd, SW_HIDE);
                        close_tray_entry_windows(entry.pid);
                    }
                    TrayMenuAction::KillProcess => {
                        terminate_tray_entry(entry.pid);
                        let _ = ShowWindow(hwnd, SW_HIDE);
                    }
                    TrayMenuAction::WinTraySettings => {
                        let _ = ShowWindow(hwnd, SW_HIDE);
                        open_uri("ms-settings:taskbar");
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
        backdrop::apply_popup_backdrop(hwnd, material, BarMode::Floating, dark, glass_opacity);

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
                _d2d: d2d,
                _dwrite: dwrite,
                rt,
                tooltip_fmt,
                badge_fmt,
                cols: TRAY_COLS,
                entries: Vec::new(),
                bitmaps: HashMap::new(),
                hovered: None,
                tracking_mouse: false,
                menu_open: false,
                pressed_idx: None,
                press_pt: (0.0, 0.0),
                dragging_idx: None,
                drag_pos: (0.0, 0.0),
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

pub fn sync_theme(material: BackdropMaterial, accent: AccentPreset, glass_opacity: u8, dark: bool) {
    TRAY_STATE.with(|cell| {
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

/// Returns the count of currently active unpinned background tray apps (used to auto-hide `^` when 0).
pub fn count_active_tray_apps() -> usize {
    let pinned = Config::load().pinned_tray;
    collect_tray_entries()
        .into_iter()
        .filter(|e| !pinned.iter().any(|p| p.eq_ignore_ascii_case(&e.exe_path)))
        .count()
}

/// Returns active tray apps that the user pinned directly onto the main taskbar.
pub fn collect_pinned_tray_entries(pinned_tray: &[String]) -> Vec<TrayEntry> {
    if pinned_tray.is_empty() {
        return Vec::new();
    }
    let all = collect_tray_entries();
    let mut out = Vec::new();
    for path in pinned_tray {
        let lower = path.to_lowercase();
        if let Some(e) = all.iter().find(|x| x.exe_path.to_lowercase() == lower) {
            out.push(e.clone());
        }
    }
    out
}

pub fn activate_tray_entry_pub(entry: &TrayEntry) {
    activate_tray_entry(entry);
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

/// Opens the hybrid right-click menu for a tray icon pinned directly on the main bar.
pub fn open_pinned_tray_menu(owner_hwnd: HWND, entry: &TrayEntry, msg: u32) {
    if try_open_native_tray_menu(entry) {
        return;
    }
    let action = show_tray_context_menu(owner_hwnd, entry, 0, 1, false, true);
    match action {
        TrayMenuAction::Open => activate_tray_entry(entry),
        TrayMenuAction::OpenFolder => open_file_location(&entry.exe_path),
        TrayMenuAction::TogglePinBar => toggle_pin_tray_on_bar(&entry.exe_path, owner_hwnd, msg),
        TrayMenuAction::CloseWindow => close_tray_entry_windows(entry.pid),
        TrayMenuAction::KillProcess => terminate_tray_entry(entry.pid),
        TrayMenuAction::WinTraySettings => open_uri("ms-settings:taskbar"),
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

    let show_params: Option<(HWND, i32, i32, i32, i32)> = TRAY_STATE.with(|cell| {
        let Ok(mut b) = cell.try_borrow_mut() else {
            return None;
        };
        let st = b.as_mut()?;
        st.main_hwnd = main_hwnd;
        st.order_saved_msg = order_saved_msg;
        unsafe {
            if IsWindowVisible(st.hwnd).as_bool() {
                let _ = KillTimer(st.hwnd, TIMER_TRAY_ANIM);
                let _ = ShowWindow(st.hwnd, SW_HIDE);
                return None;
            }

            let pinned_set = Config::load().pinned_tray;
            st.entries = collect_tray_entries()
                .into_iter()
                .filter(|e| !pinned_set.iter().any(|p| p.eq_ignore_ascii_case(&e.exe_path)))
                .collect();
            // Prune stale bitmaps for apps that exited
            let active_paths: HashSet<&str> =
                st.entries.iter().map(|e| e.exe_path.as_str()).collect();
            st.bitmaps
                .retain(|k, _| active_paths.contains(k.as_str()));
            st.hovered = None;
            st.pressed_idx = None;
            st.dragging_idx = None;
            st.menu_open = false;
            st.material = material;
            st.accent = accent;
            st.glass_opacity = glass_opacity;
            st.dark = dark;

            let count = st.entries.len();
            let grid_cols = if count > 24 {
                6
            } else if count > 16 {
                5
            } else {
                TRAY_COLS
            };
            st.cols = grid_cols;
            let cols = if count == 0 {
                1
            } else {
                count.min(grid_cols)
            };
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

            backdrop::apply_popup_backdrop(st.hwnd, material, BarMode::Floating, dark, glass_opacity);

            let mon = taskbar_native::monitor_rect_at(anchor_x, bar_top_y);
            let gap = (10.0 * scale).round() as i32;
            let slide_px = (10.0 * scale).round() as i32;
            let x = (anchor_x - px_w / 2)
                .clamp(mon.left + 10, (mon.right - px_w - 10).max(mon.left + 10));
            let y = (bar_top_y - px_h - gap)
                .clamp(mon.top + 10, (mon.bottom - px_h - 10).max(mon.top + 10));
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

    #[test]
    fn test_sort_and_merge_tray_order() {
        let mut entries = vec![
            TrayEntry { name: "Alpha".into(), exe_path: "C:\\a.exe".into(), pid: 1 },
            TrayEntry { name: "Beta".into(), exe_path: "C:\\b.exe".into(), pid: 2 },
            TrayEntry { name: "Gamma".into(), exe_path: "C:\\c.exe".into(), pid: 3 },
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
        assert_eq!(nearest_cell_index(PAD + 5.0, PAD + 5.0, 6), 0);
        assert_eq!(nearest_cell_index(PAD + CELL_SZ + 5.0, PAD + 5.0, 6), 1);
        assert_eq!(nearest_cell_index(PAD + 5.0, PAD + CELL_SZ + 5.0, 6), 4);
        assert_eq!(nearest_cell_index(999.0, 999.0, 6), 5);
    }
}
