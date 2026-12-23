use std::cell::RefCell;
use std::collections::HashMap;
use std::ffi::c_void;
use std::mem::size_of;
use std::os::windows::ffi::OsStrExt;
use std::path::Path;

use windows::core::{PCWSTR, PWSTR};
use windows::Win32::Foundation::{BOOL, HWND, LPARAM, POINT, WPARAM};
use windows::Win32::Graphics::Dwm::{DwmGetWindowAttribute, DWMWA_CLOAKED};
use windows::Win32::System::Threading::{
    AttachThreadInput, GetCurrentThreadId, OpenProcess, QueryFullProcessImageNameW,
    PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    SendInput, INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT, KEYEVENTF_EXTENDEDKEY, KEYEVENTF_KEYUP,
    VIRTUAL_KEY, VK_MENU,
};
use windows::Win32::UI::Shell::ShellExecuteW;
use windows::Win32::UI::WindowsAndMessaging::{
    AllowSetForegroundWindow, BringWindowToTop, EnumWindows, GetAncestor, GetClassNameW,
    GetCursorPos, GetForegroundWindow, GetLastActivePopup, GetWindow, GetWindowLongPtrW,
    GetWindowTextLengthW, GetWindowTextW, GetWindowThreadProcessId, IsIconic, IsWindow,
    IsWindowVisible, PostMessageW, SetCursorPos, SetForegroundWindow, ShowWindow, ShowWindowAsync,
    ASFW_ANY, GA_ROOTOWNER, GWL_EXSTYLE, GW_HWNDNEXT, GW_OWNER, SC_CLOSE, SC_MINIMIZE, SW_MINIMIZE,
    SW_RESTORE, SW_SHOW, WM_CLOSE, WM_SYSCOMMAND, WS_EX_APPWINDOW, WS_EX_NOACTIVATE,
    WS_EX_TOOLWINDOW,
};

use crate::config::PinnedApp;
use crate::icons::{extract_icon_for_window, IconRgba};

#[derive(Debug, Clone)]
pub struct AppItem {
    pub hwnd: Option<HWND>,
    pub all_hwnds: Vec<HWND>,
    pub title: String,
    pub exe_path: String,
    pub is_active: bool,
    pub is_pinned: bool,
    pub icon_key: String,
}

fn should_skip_window_style(ex_style: u32, has_owner: bool, is_root_or_last_popup: bool) -> bool {
    if (ex_style & WS_EX_TOOLWINDOW.0) != 0 {
        return true;
    }
    if (ex_style & WS_EX_NOACTIVATE.0) != 0 && (ex_style & WS_EX_APPWINDOW.0) == 0 {
        return true;
    }
    if (ex_style & WS_EX_APPWINDOW.0) == 0 && (has_owner || !is_root_or_last_popup) {
        return true;
    }
    false
}

fn is_ignored_window_class(class_name: &str) -> bool {
    matches!(
        class_name,
        "Progman"
            | "WorkerW"
            | "Shell_TrayWnd"
            | "Shell_SecondaryTrayWnd"
            | "Windows.UI.Core.CoreWindow"
    )
}

fn is_taskbar_window(hwnd: HWND, own_hwnd: HWND) -> bool {
    unsafe {
        if hwnd == own_hwnd || !IsWindowVisible(hwnd).as_bool() {
            return false;
        }
        let ex_style = GetWindowLongPtrW(hwnd, GWL_EXSTYLE) as u32;
        let has_owner = GetWindow(hwnd, GW_OWNER)
            .map(|o| !o.is_invalid())
            .unwrap_or(false);
        let is_root_or_last_popup = {
            let root = GetAncestor(hwnd, GA_ROOTOWNER);
            root == hwnd || GetLastActivePopup(root) == hwnd
        };
        if should_skip_window_style(ex_style, has_owner, is_root_or_last_popup) {
            return false;
        }

        // Skip UWP / Windows 11 cloaked (suspended or other-desktop) windows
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
            return false;
        }

        // Skip windows with empty title
        if GetWindowTextLengthW(hwnd) == 0 {
            return false;
        }

        // Skip Program Manager / Shell windows
        let mut class_buf = [0u16; 64];
        let len = GetClassNameW(hwnd, &mut class_buf);
        if len > 0 {
            let class_name = String::from_utf16_lossy(&class_buf[..len as usize]);
            if is_ignored_window_class(class_name.as_str()) {
                return false;
            }
        }

        true
    }
}

pub fn get_window_title(hwnd: HWND) -> String {
    unsafe {
        let len = GetWindowTextLengthW(hwnd);
        if len <= 0 {
            return String::new();
        }
        let mut buf = vec![0u16; (len + 1) as usize];
        let copied = GetWindowTextW(hwnd, &mut buf);
        String::from_utf16_lossy(&buf[..copied as usize])
    }
}

pub fn get_window_exe_path(hwnd: HWND) -> String {
    let mut pid: u32 = 0;
    unsafe {
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
    }
    if pid == 0 {
        return String::new();
    }
    if let Some(cached) = PID_EXE_CACHE.with(|c| c.borrow().get(&pid).cloned()) {
        return cached;
    }
    let resolved = unsafe {
        let Ok(proc_handle) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) else {
            // Negative-cache elevated/protected PIDs so EnumWindows polls don't retry forever
            PID_EXE_CACHE.with(|c| {
                c.borrow_mut().insert(pid, String::new());
            });
            return String::new();
        };
        let mut buf = [0u16; 1024];
        let mut size = buf.len() as u32;
        let ok = QueryFullProcessImageNameW(
            proc_handle,
            PROCESS_NAME_WIN32,
            PWSTR(buf.as_mut_ptr()),
            &mut size,
        )
        .is_ok();
        let _ = windows::Win32::Foundation::CloseHandle(proc_handle);
        if ok && size > 0 {
            String::from_utf16_lossy(&buf[..size as usize])
        } else {
            String::new()
        }
    };
    if !resolved.is_empty() {
        PID_EXE_CACHE.with(|c| {
            c.borrow_mut().insert(pid, resolved.clone());
        });
    }
    resolved
}

type WinTuple = (HWND, String, String, bool);

struct EnumCtx {
    own_hwnd: HWND,
    foreground: HWND,
    windows: Vec<WinTuple>,
    seen_pids: std::collections::HashSet<u32>,
}

unsafe extern "system" fn enum_proc(hwnd: HWND, lparam: LPARAM) -> BOOL {
    let ctx = &mut *(lparam.0 as *mut EnumCtx);
    if is_taskbar_window(hwnd, ctx.own_hwnd) {
        let mut pid: u32 = 0;
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
        if pid != 0 {
            ctx.seen_pids.insert(pid);
        }
        let title = get_window_title(hwnd);
        let exe = get_window_exe_path(hwnd);
        let active = hwnd == ctx.foreground;
        ctx.windows.push((hwnd, title, exe, active));
    }
    BOOL(1)
}

thread_local! {
    /// Preserves stable icon ordering across Z-order changes when switching windows.
    static STABLE_ORDER: RefCell<Vec<String>> = const { RefCell::new(Vec::new()) };
    /// Caches PID -> executable path across EnumWindows polls to avoid repeated OpenProcess calls.
    static PID_EXE_CACHE: RefCell<std::collections::HashMap<u32, String>> = RefCell::new(std::collections::HashMap::new());
}

/// Reorders an unpinned app group inside `STABLE_ORDER` when the user drags an icon on the bar.
pub fn reorder_unpinned(from_key: &str, to_key: &str) {
    let strip = |k: &str| k.strip_prefix("path:").unwrap_or(k).to_lowercase();
    let fk = strip(from_key);
    let tk = strip(to_key);
    if fk == tk {
        return;
    }
    STABLE_ORDER.with(|cell| {
        let mut order = cell.borrow_mut();
        if let (Some(fi), Some(ti)) = (
            order.iter().position(|k| k == &fk),
            order.iter().position(|k| k == &tk),
        ) {
            let item = order.remove(fi);
            order.insert(ti, item);
        }
    });
}

/// Collects pinned apps + open top-level windows, grouping multiple windows of the same app
/// into a single clean icon (macOS / GNOME style) with stable icon ordering.
pub fn collect_app_items(own_hwnd: HWND, pinned: &[PinnedApp]) -> Vec<AppItem> {
    let foreground = unsafe { GetForegroundWindow() };
    let mut ctx = EnumCtx {
        own_hwnd,
        foreground,
        windows: Vec::new(),
        seen_pids: std::collections::HashSet::new(),
    };
    unsafe {
        let _ = EnumWindows(Some(enum_proc), LPARAM(&mut ctx as *mut EnumCtx as isize));
    }
    // Prune exited PIDs so recycled PIDs never return stale paths
    PID_EXE_CACHE.with(|c| {
        c.borrow_mut().retain(|pid, _| ctx.seen_pids.contains(pid));
    });

    build_app_items(ctx.windows, pinned)
}

fn build_app_items(windows: Vec<WinTuple>, pinned: &[PinnedApp]) -> Vec<AppItem> {
    // Group open windows by lowercase exe_path (keep UWP ApplicationFrameHost windows distinct)
    let mut groups: Vec<(String, Vec<WinTuple>)> = Vec::new();
    for win in windows {
        let lower_exe = win.2.to_lowercase();
        let is_uwp_host = lower_exe.ends_with("\\applicationframehost.exe");
        let key = if !lower_exe.is_empty() && !is_uwp_host {
            lower_exe
        } else {
            format!("hwnd:{}", win.0 .0 as isize)
        };
        if let Some((_, list)) = groups.iter_mut().find(|(k, _)| k == &key) {
            list.push(win);
        } else {
            groups.push((key, vec![win]));
        }
    }

    let mut items = Vec::new();
    let mut consumed_keys: Vec<String> = Vec::new();

    // 1. Pinned apps first (always in pinned config order)
    for pin in pinned {
        let pin_lower = pin.exe_path.to_lowercase();
        let is_uwp_pin = pin_lower.starts_with("shell:appsfolder\\");
        let pin_name_lower = pin.name.trim().to_lowercase();
        let matched = groups
            .iter()
            .find(|(k, _)| !consumed_keys.contains(k) && k == &pin_lower)
            .or_else(|| {
            if !is_uwp_pin || pin_name_lower.is_empty() {
                return None;
            }
            // Match pinned UWP/Store apps (e.g. Terminal -> WindowsTerminal.exe, Calculator -> ApplicationFrameHost)
            // against running windows so they merge into a single taskbar icon instead of duplicating.
            groups.iter().find(|(k, list)| {
                if consumed_keys.contains(k) {
                    return false;
                }
                list.iter().any(|w| {
                    let stem = Path::new(&w.2)
                        .file_stem()
                        .and_then(|s| s.to_str())
                        .unwrap_or("")
                        .to_lowercase();
                    let title_l = w.1.to_lowercase();
                    (pin_name_lower == "terminal" && (stem == "windowsterminal" || stem == "wt"))
                        || (!stem.is_empty() && stem == pin_name_lower)
                        || (w.2.to_lowercase().ends_with("\\applicationframehost.exe")
                            && (title_l == pin_name_lower
                                || title_l.contains(&pin_name_lower)))
                })
            })
        });
        if let Some((matched_key, list)) = matched {
            consumed_keys.push(matched_key.clone());
            let active_win = list.iter().find(|w| w.3).unwrap_or(&list[0]);
            let mut all_hwnds: Vec<HWND> = list.iter().map(|w| w.0).collect();
            // Stable order by HWND value so cycling through 3+ windows never ping-pongs in Z-order
            all_hwnds.sort_by_key(|h| h.0 as usize);
            items.push(AppItem {
                hwnd: Some(active_win.0),
                all_hwnds,
                title: active_win.1.clone(),
                exe_path: if is_uwp_pin {
                    pin.exe_path.clone()
                } else {
                    active_win.2.clone()
                },
                is_active: list.iter().any(|w| w.3),
                is_pinned: true,
                icon_key: format!("path:{}", pin_lower),
            });
        } else {
            items.push(AppItem {
                hwnd: None,
                all_hwnds: Vec::new(),
                title: pin.name.clone(),
                exe_path: pin.exe_path.clone(),
                is_active: false,
                is_pinned: true,
                icon_key: format!("path:{}", pin_lower),
            });
        }
    }

    // 2. Remaining open unpinned app groups in STABLE first-seen order (never jumps on focus!)
    let mut unpinned_map: HashMap<String, Vec<WinTuple>> = HashMap::new();
    for (key, list) in groups {
        if !consumed_keys.contains(&key) {
            unpinned_map.insert(key, list);
        }
    }

    let ordered_keys: Vec<String> = STABLE_ORDER.with(|cell| {
        let mut order = cell.borrow_mut();
        // Remove closed apps
        order.retain(|k| unpinned_map.contains_key(k));
        // Append newly opened apps at the end in deterministic order
        let mut new_keys: Vec<String> = unpinned_map
            .keys()
            .filter(|k| !order.contains(k))
            .cloned()
            .collect();
        new_keys.sort();
        order.extend(new_keys);
        order.clone()
    });

    for key in ordered_keys {
        if let Some(list) = unpinned_map.remove(&key) {
            let active_win = list.iter().find(|w| w.3).unwrap_or(&list[0]);
            let mut all_hwnds: Vec<HWND> = list.iter().map(|w| w.0).collect();
            all_hwnds.sort_by_key(|h| h.0 as usize);
            let is_uwp_host = active_win
                .2
                .to_lowercase()
                .ends_with("\\applicationframehost.exe");
            let icon_key = if is_uwp_host {
                key.clone()
            } else if !active_win.2.is_empty() {
                format!("path:{}", active_win.2.to_lowercase())
            } else {
                format!("hwnd:{}", active_win.0 .0 as isize)
            };
            items.push(AppItem {
                hwnd: Some(active_win.0),
                all_hwnds,
                title: active_win.1.clone(),
                exe_path: active_win.2.clone(),
                is_active: list.iter().any(|w| w.3),
                is_pinned: false,
                icon_key,
            });
        }
    }

    items
}

unsafe fn unlock_foreground_lock() {
    // TinyBar uses WS_EX_NOACTIVATE / MA_NOACTIVATE so it never owns the Windows foreground
    // lock. A masked Alt press/release (with 0xFF so no menu bar activates) grants foreground
    // switch permission cleanly, including for elevated (UIPI) windows like Task Manager.
    let make_key = |vk: u16, flags| INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: VIRTUAL_KEY(vk),
                wScan: 0,
                dwFlags: flags,
                time: 0,
                dwExtraInfo: 0,
            },
        },
    };
    let inputs = [
        make_key(VK_MENU.0, KEYEVENTF_EXTENDEDKEY),
        make_key(0xFF, KEYEVENTF_EXTENDEDKEY),
        make_key(0xFF, KEYEVENTF_EXTENDEDKEY | KEYEVENTF_KEYUP),
        make_key(VK_MENU.0, KEYEVENTF_EXTENDEDKEY | KEYEVENTF_KEYUP),
    ];
    let _ = SendInput(&inputs, size_of::<INPUT>() as i32);
}

pub unsafe fn restore_and_focus_window(hwnd: HWND) {
    let mut saved_pt = POINT::default();
    let has_saved = GetCursorPos(&mut saved_pt).is_ok();

    if IsIconic(hwnd).as_bool() {
        let _ = ShowWindowAsync(hwnd, SW_RESTORE);
    } else {
        let _ = ShowWindow(hwnd, SW_SHOW);
    }
    let _ = AllowSetForegroundWindow(ASFW_ANY);
    let _ = SetForegroundWindow(hwnd);
    if GetForegroundWindow() != hwnd {
        let fg = GetForegroundWindow();
        let fg_thread = if !fg.is_invalid() {
            GetWindowThreadProcessId(fg, None)
        } else {
            0
        };
        let cur_thread = GetCurrentThreadId();
        let attached = fg_thread != 0
            && fg_thread != cur_thread
            && AttachThreadInput(cur_thread, fg_thread, true).as_bool();
        let _ = AllowSetForegroundWindow(ASFW_ANY);
        let _ = SetForegroundWindow(hwnd);
        let _ = BringWindowToTop(hwnd);
        if attached {
            let _ = AttachThreadInput(cur_thread, fg_thread, false);
        }
        if GetForegroundWindow() != hwnd {
            unlock_foreground_lock();
            let _ = SetForegroundWindow(hwnd);
            let _ = BringWindowToTop(hwnd);
        }
    }

    if has_saved {
        let mut after_pt = POINT::default();
        if GetCursorPos(&mut after_pt).is_ok()
            && ((after_pt.x - saved_pt.x).abs() > 40 || (after_pt.y - saved_pt.y).abs() > 40)
        {
            let _ = SetCursorPos(saved_pt.x, saved_pt.y);
        }
    }
}

unsafe fn minimize_window(hwnd: HWND) {
    // Use WM_SYSCOMMAND(SC_MINIMIZE) like Explorer's taskbar so Windows preserves
    // WPF_RESTORETOMAXIMIZED and avoids cross-thread ShowWindow deadlocks.
    if PostMessageW(hwnd, WM_SYSCOMMAND, WPARAM(SC_MINIMIZE as usize), LPARAM(0)).is_ok() {
        return;
    }
    // PostMessageW fails with ERROR_ACCESS_DENIED (UIPI) when minimizing an elevated window
    // (e.g. Task Manager) from a non-elevated TinyBar. Try ShowWindowAsync first; if still
    // blocked by UIPI, switch focus to the next visible non-minimized window underneath.
    let _ = ShowWindowAsync(hwnd, SW_MINIMIZE);
    if !IsIconic(hwnd).as_bool() && GetForegroundWindow() == hwnd {
        let mut cur = GetWindow(hwnd, GW_HWNDNEXT).unwrap_or_default();
        while !cur.is_invalid() {
            if is_taskbar_window(cur, hwnd) && !IsIconic(cur).as_bool() {
                unlock_foreground_lock();
                let _ = SetForegroundWindow(cur);
                let _ = BringWindowToTop(cur);
                return;
            }
            cur = GetWindow(cur, GW_HWNDNEXT).unwrap_or_default();
        }
    }
}

/// Focuses an open window, cycles through grouped windows if multiple are open,
/// minimizes if single & already active, or launches a pinned app.
pub fn activate_app_item(item: &AppItem) {
    if item.all_hwnds.len() > 1 {
        unsafe {
            let live: Vec<HWND> = item
                .all_hwnds
                .iter()
                .copied()
                .filter(|&h| IsWindow(h).as_bool())
                .collect();
            if let Some(&next_hwnd) = {
                let fg = GetForegroundWindow();
                if let Some(pos) = live.iter().position(|&h| h == fg) {
                    live.get((pos + 1) % live.len())
                } else {
                    live.first()
                }
            } {
                restore_and_focus_window(next_hwnd);
                return;
            }
        }
        if item.is_pinned && !item.exe_path.is_empty() {
            launch_exe(&item.exe_path);
        }
        return;
    }

    if let Some(hwnd) = item.hwnd {
        unsafe {
            if IsWindow(hwnd).as_bool() {
                let fg = GetForegroundWindow();
                let is_fg = fg == hwnd || (!fg.is_invalid() && GetAncestor(fg, GA_ROOTOWNER) == hwnd);
                if IsIconic(hwnd).as_bool() {
                    restore_and_focus_window(hwnd);
                } else if is_fg {
                    minimize_window(hwnd);
                } else {
                    restore_and_focus_window(hwnd);
                }
                return;
            }
        }
        if item.is_pinned && !item.exe_path.is_empty() {
            launch_exe(&item.exe_path);
        }
    } else if !item.exe_path.is_empty() {
        launch_exe(&item.exe_path);
    }
}

pub fn close_window(hwnd: HWND) {
    unsafe {
        if PostMessageW(hwnd, WM_SYSCOMMAND, WPARAM(SC_CLOSE as usize), LPARAM(0)).is_err() {
            let _ = PostMessageW(hwnd, WM_CLOSE, WPARAM(0), LPARAM(0));
        }
    }
}

pub fn launch_exe(path: &str) {
    if path.to_lowercase().starts_with("shell:appsfolder\\") {
        let exe: Vec<u16> = "explorer.exe\0".encode_utf16().collect();
        let arg: Vec<u16> = path.encode_utf16().chain(std::iter::once(0)).collect();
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
        return;
    }
    let wide_path: Vec<u16> = Path::new(path)
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    unsafe {
        ShellExecuteW(
            HWND::default(),
            PCWSTR::null(),
            PCWSTR(wide_path.as_ptr()),
            PCWSTR::null(),
            PCWSTR::null(),
            SW_SHOW,
        );
    }
}

pub fn launch_exe_admin(path: &str) {
    if path.is_empty() {
        return;
    }
    let wide_path: Vec<u16> = Path::new(path)
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    let verb: Vec<u16> = "runas\0".encode_utf16().collect();
    unsafe {
        ShellExecuteW(
            HWND::default(),
            PCWSTR(verb.as_ptr()),
            PCWSTR(wide_path.as_ptr()),
            PCWSTR::null(),
            PCWSTR::null(),
            SW_SHOW,
        );
    }
}

pub fn open_file_location(path: &str) {
    if path.is_empty() {
        return;
    }
    let exe: Vec<u16> = "explorer.exe\0".encode_utf16().collect();
    let arg: Vec<u16> = format!("/select,\"{}\"\0", path).encode_utf16().collect();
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

/// Extracts high-res premultiplied BGRA pixels from an HWND or exe path and caches them.
pub fn get_or_extract_icon<'a>(
    cache: &'a mut HashMap<String, Option<IconRgba>>,
    item: &AppItem,
) -> Option<&'a IconRgba> {
    if !cache.contains_key(&item.icon_key) {
        let extracted = extract_icon_for_window(item.hwnd, &item.exe_path);
        cache.insert(item.icon_key.clone(), extracted);
    }
    cache.get(&item.icon_key).and_then(|v| v.as_ref())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fake_hwnd(id: usize) -> HWND {
        HWND(id as *mut c_void)
    }

    fn clear_stable_order() {
        STABLE_ORDER.with(|c| c.borrow_mut().clear());
    }

    #[test]
    fn test_should_skip_window_style_and_ignored_classes() {
        assert!(should_skip_window_style(WS_EX_TOOLWINDOW.0, false, true));
        assert!(should_skip_window_style(WS_EX_NOACTIVATE.0, false, true));
        assert!(!should_skip_window_style(
            WS_EX_NOACTIVATE.0 | WS_EX_APPWINDOW.0,
            false,
            true
        ));
        assert!(should_skip_window_style(0, true, true));
        assert!(should_skip_window_style(0, false, false));
        assert!(!should_skip_window_style(WS_EX_APPWINDOW.0, true, false));
        assert!(!should_skip_window_style(0, false, true));

        assert!(is_ignored_window_class("Progman"));
        assert!(is_ignored_window_class("Shell_TrayWnd"));
        assert!(is_ignored_window_class("Windows.UI.Core.CoreWindow"));
        assert!(!is_ignored_window_class("Notepad"));
    }

    #[test]
    fn test_build_app_items_groups_same_exe_and_sorts_hwnds() {
        clear_stable_order();
        let windows = vec![
            (
                fake_hwnd(300),
                "Doc B".to_string(),
                r"C:\Tools\Code.exe".to_string(),
                false,
            ),
            (
                fake_hwnd(100),
                "Doc A".to_string(),
                r"c:\tools\code.exe".to_string(),
                true,
            ),
        ];
        let items = build_app_items(windows, &[]);
        assert_eq!(items.len(), 1);
        let item = &items[0];
        assert!(item.is_active);
        assert!(!item.is_pinned);
        assert_eq!(item.title, "Doc A");
        assert_eq!(item.hwnd, Some(fake_hwnd(100)));
        assert_eq!(item.all_hwnds, vec![fake_hwnd(100), fake_hwnd(300)]);
        assert_eq!(item.icon_key, r"path:c:\tools\code.exe");
        clear_stable_order();
    }

    #[test]
    fn test_build_app_items_keeps_uwp_host_windows_distinct() {
        clear_stable_order();
        let windows = vec![
            (
                fake_hwnd(11),
                "Calculator".to_string(),
                r"C:\Windows\System32\ApplicationFrameHost.exe".to_string(),
                false,
            ),
            (
                fake_hwnd(22),
                "Settings".to_string(),
                r"C:\Windows\System32\ApplicationFrameHost.exe".to_string(),
                true,
            ),
        ];
        let items = build_app_items(windows, &[]);
        assert_eq!(items.len(), 2);
        assert_eq!(items[0].icon_key, "hwnd:11");
        assert_eq!(items[1].icon_key, "hwnd:22");
        assert!(!items[0].is_active);
        assert!(items[1].is_active);
        clear_stable_order();
    }

    #[test]
    fn test_build_app_items_matches_pinned_win32_and_uwp_apps() {
        clear_stable_order();
        let pinned = vec![
            PinnedApp {
                name: "Terminal".to_string(),
                exe_path: r"shell:AppsFolder\Microsoft.WindowsTerminal_8wekyb3d8bbwe!App".to_string(),
            },
            PinnedApp {
                name: "Calculator".to_string(),
                exe_path: r"shell:AppsFolder\Microsoft.WindowsCalculator_8wekyb3d8bbwe!App"
                    .to_string(),
            },
            PinnedApp {
                name: "Notepad".to_string(),
                exe_path: r"C:\Windows\System32\notepad.exe".to_string(),
            },
        ];
        let windows = vec![
            (
                fake_hwnd(1),
                "PowerShell".to_string(),
                r"C:\Program Files\WindowsApps\WindowsTerminal.exe".to_string(),
                true,
            ),
            (
                fake_hwnd(2),
                "Calculator".to_string(),
                r"C:\Windows\System32\ApplicationFrameHost.exe".to_string(),
                false,
            ),
        ];
        let items = build_app_items(windows, &pinned);
        assert_eq!(items.len(), 3);
        // Terminal matched WindowsTerminal.exe and kept its shell:AppsFolder icon path
        assert!(items[0].is_pinned);
        assert_eq!(items[0].hwnd, Some(fake_hwnd(1)));
        assert!(items[0].is_active);
        assert_eq!(items[0].exe_path, pinned[0].exe_path);

        // Calculator matched ApplicationFrameHost.exe by title
        assert!(items[1].is_pinned);
        assert_eq!(items[1].hwnd, Some(fake_hwnd(2)));

        // Unlaunched pinned Notepad stays in pinned list with hwnd == None
        assert!(items[2].is_pinned);
        assert_eq!(items[2].hwnd, None);
        assert_eq!(items[2].title, "Notepad");
        clear_stable_order();
    }

    #[test]
    fn test_stable_order_and_reorder_unpinned() {
        clear_stable_order();
        let initial = vec![
            (fake_hwnd(1), "Z".to_string(), r"C:\z.exe".to_string(), false),
            (fake_hwnd(2), "A".to_string(), r"C:\a.exe".to_string(), true),
            (fake_hwnd(3), "M".to_string(), r"C:\m.exe".to_string(), false),
        ];
        let first = build_app_items(initial, &[]);
        let keys_first: Vec<&str> = first.iter().map(|i| i.title.as_str()).collect();
        assert_eq!(keys_first, vec!["A", "M", "Z"]);

        // Reorder Z before A using "path:" prefix (mixed case)
        reorder_unpinned(r"path:C:\Z.EXE", r"path:c:\a.exe");
        // Focus switches to Z and window list arrives in reversed Z-order: order must stay Z, A, M
        let updated = vec![
            (fake_hwnd(3), "M".to_string(), r"C:\m.exe".to_string(), false),
            (fake_hwnd(2), "A".to_string(), r"C:\a.exe".to_string(), false),
            (fake_hwnd(1), "Z".to_string(), r"C:\z.exe".to_string(), true),
        ];
        let second = build_app_items(updated, &[]);
        let keys_second: Vec<&str> = second.iter().map(|i| i.title.as_str()).collect();
        assert_eq!(keys_second, vec!["Z", "A", "M"]);
        clear_stable_order();
    }

    #[test]
    fn test_get_or_extract_icon_returns_cached_entry_without_shell_lookup() {
        let mut cache: HashMap<String, Option<IconRgba>> = HashMap::new();
        cache.insert(
            "path:cached_app".to_string(),
            Some(IconRgba {
                width: 2,
                height: 2,
                bgra: vec![255; 16],
            }),
        );
        cache.insert("path:cached_none".to_string(), None);

        let item_some = AppItem {
            hwnd: None,
            all_hwnds: Vec::new(),
            title: "Cached".to_string(),
            exe_path: String::new(),
            is_active: false,
            is_pinned: true,
            icon_key: "path:cached_app".to_string(),
        };
        let icon = get_or_extract_icon(&mut cache, &item_some).unwrap();
        assert_eq!(icon.width, 2);
        assert_eq!(icon.bgra.len(), 16);

        let item_none = AppItem {
            icon_key: "path:cached_none".to_string(),
            ..item_some
        };
        assert!(get_or_extract_icon(&mut cache, &item_none).is_none());
    }
}
