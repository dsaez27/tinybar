use std::ffi::c_void;
use std::mem::size_of;
use std::os::windows::ffi::OsStrExt;
use std::path::Path;

use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{BOOL, HWND, LPARAM, RECT, WPARAM};
use windows::Win32::Graphics::Dwm::{DwmGetWindowAttribute, DWMWA_CLOAKED};
use windows::Win32::Media::Audio::Endpoints::IAudioEndpointVolume;
use windows::Win32::Media::Audio::{eConsole, eRender, IMMDeviceEnumerator, MMDeviceEnumerator};
use windows::Win32::Networking::NetworkListManager::{
    INetworkListManager, NetworkListManager,
};
use windows::Win32::System::Com::{CoCreateInstance, CLSCTX_ALL};
use windows::Win32::System::Power::{GetSystemPowerStatus, SYSTEM_POWER_STATUS};
use windows::Win32::System::SystemInformation::GetLocalTime;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    SendInput, INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT, KEYEVENTF_KEYUP, VIRTUAL_KEY, VK_A,
    VK_D, VK_LWIN, VK_MEDIA_NEXT_TRACK, VK_MEDIA_PLAY_PAUSE, VK_MEDIA_PREV_TRACK, VK_N,
};
use windows::Win32::UI::Shell::ShellExecuteW;
use windows::Win32::UI::WindowsAndMessaging::{
    EnumWindows, FindWindowExW, FindWindowW, GetClassNameW, GetTopWindow, GetWindow,
    GetWindowLongW, GetWindowRect, IsIconic, IsWindowVisible, PostMessageW, GWL_EXSTYLE,
    GW_HWNDNEXT, SC_TASKLIST, SW_SHOW, WM_SYSCOMMAND, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW,
    WS_EX_TOPMOST,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct VolumeState {
    pub percent: u8,
    pub muted: bool,
    pub available: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NetworkState {
    Connected,
    Disconnected,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BatteryState {
    pub percent: u8,
    pub charging: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SystemSnapshot {
    pub volume: VolumeState,
    pub network: NetworkState,
    pub battery: Option<BatteryState>,
    pub tray_count: usize,
    pub time_str: String,
    pub date_str: String,
}

fn send_key_combo(keys: &[VIRTUAL_KEY]) {
    let mut inputs = Vec::with_capacity(keys.len() * 2);
    for &vk in keys {
        inputs.push(INPUT {
            r#type: INPUT_KEYBOARD,
            Anonymous: INPUT_0 {
                ki: KEYBDINPUT {
                    wVk: vk,
                    ..Default::default()
                },
            },
        });
    }
    for &vk in keys.iter().rev() {
        inputs.push(INPUT {
            r#type: INPUT_KEYBOARD,
            Anonymous: INPUT_0 {
                ki: KEYBDINPUT {
                    wVk: vk,
                    dwFlags: KEYEVENTF_KEYUP,
                    ..Default::default()
                },
            },
        });
    }
    unsafe {
        SendInput(&inputs, size_of::<INPUT>() as i32);
    }
}

/// Opens the native Windows 11 Start Menu reliably via Shell_TrayWnd SC_TASKLIST
/// (with VK_LWIN fallback).
#[allow(dead_code)]
pub fn open_start_menu() {
    unsafe {
        if let Some(tray) = crate::taskbar_native::find_explorer_tray_hwnd() {
            let _ = PostMessageW(tray, WM_SYSCOMMAND, WPARAM(SC_TASKLIST as usize), LPARAM(0));
            return;
        }
    }
    send_key_combo(&[VK_LWIN]);
}

/// Opens the native Windows 11 Calendar & Notification Center (Win + N).
pub fn open_calendar_center() {
    send_key_combo(&[VK_LWIN, VK_N]);
}

/// Sends global media transport keys (works with Brave, Chrome, Spotify, VLC, etc.).
pub fn media_prev() {
    send_key_combo(&[VK_MEDIA_PREV_TRACK]);
}

pub fn media_play_pause() {
    send_key_combo(&[VK_MEDIA_PLAY_PAUSE]);
}

pub fn media_next() {
    send_key_combo(&[VK_MEDIA_NEXT_TRACK]);
}

/// Opens the native Windows 11 Quick Settings flyout (Win + A).
#[allow(dead_code)]
pub fn open_quick_settings() {
    send_key_combo(&[VK_LWIN, VK_A]);
}

/// Locates the top-level desktop host window (`Progman` or the `WorkerW` that owns
/// `SHELLDLL_DefView`), matching both standard Windows 11 24H2–26H2 and live-wallpaper hosts.
pub fn find_desktop_host_hwnd() -> Option<HWND> {
    unsafe {
        let progman = FindWindowW(w!("Progman"), None).unwrap_or_default();
        if !progman.is_invalid()
            && FindWindowExW(progman, HWND::default(), w!("SHELLDLL_DefView"), None)
                .map(|h| !h.is_invalid())
                .unwrap_or(false)
        {
            return Some(progman);
        }

        unsafe extern "system" fn enum_desktop_host(hwnd: HWND, lparam: LPARAM) -> BOOL {
            let out = &mut *(lparam.0 as *mut HWND);
            if FindWindowExW(hwnd, HWND::default(), w!("SHELLDLL_DefView"), None)
                .map(|h| !h.is_invalid())
                .unwrap_or(false)
            {
                *out = hwnd;
                return BOOL(0);
            }
            BOOL(1)
        }

        let mut host = HWND::default();
        let _ = EnumWindows(Some(enum_desktop_host), LPARAM(&mut host as *mut HWND as isize));
        if !host.is_invalid() {
            return Some(host);
        }
        if !progman.is_invalid() {
            Some(progman)
        } else {
            None
        }
    }
}

unsafe fn is_normal_app_window_for_desktop_check(hwnd: HWND) -> bool {
    if !IsWindowVisible(hwnd).as_bool() {
        return false;
    }
    let ex = GetWindowLongW(hwnd, GWL_EXSTYLE) as u32;
    if (ex & (WS_EX_TOOLWINDOW.0 | WS_EX_NOACTIVATE.0 | WS_EX_TOPMOST.0)) != 0 {
        return false;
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
        return false;
    }
    let mut cls_buf = [0u16; 64];
    let clen = GetClassNameW(hwnd, &mut cls_buf);
    if clen > 0 {
        let cls = String::from_utf16_lossy(&cls_buf[..clen as usize]);
        if matches!(
            cls.as_str(),
            "Progman"
                | "WorkerW"
                | "Shell_TrayWnd"
                | "Shell_SecondaryTrayWnd"
                | "Windows.UI.Core.CoreWindow"
                | "TinyBarWindowClass"
                | "TinyStartMenuClass"
                | "TinyStartPaletteClass"
                | "TinySettingsWindowClass"
                | "TinyQuickSettingsClass"
                | "TinyCalendarClass"
                | "TinyTrayFlyoutClass"
                | "TinyGlassMenuClass"
                | "TinyPreviewClass"
                | "TinyPeekWindowClass"
                | "TinyPeekGlassClass"
                | "TinyTooltipClass"
        ) {
            return false;
        }
    }
    if !IsIconic(hwnd).as_bool() {
        let mut rc = RECT::default();
        if GetWindowRect(hwnd, &mut rc).is_err()
            || (rc.right - rc.left) < 40
            || (rc.bottom - rc.top) < 40
        {
            return false;
        }
    }
    true
}

/// Returns `true` when Windows Explorer is currently in "Show Desktop" mode: the desktop host
/// sits above every non-minimized normal app window in Z-order and at least one app window exists
/// that toggling Show Desktop will restore (matches Explorer's "Mostrar ventanas abiertas" state).
pub fn is_desktop_shown() -> bool {
    let Some(desktop_host) = find_desktop_host_hwnd() else {
        return false;
    };
    unsafe {
        let Ok(mut cur) = GetTopWindow(HWND::default()) else {
            return false;
        };
        let mut reached_desktop = false;
        let mut has_restorable_app = false;
        let mut guard = 0usize;
        while !cur.is_invalid() && guard < 1024 {
            guard += 1;
            if cur == desktop_host {
                reached_desktop = true;
            } else if is_normal_app_window_for_desktop_check(cur) {
                let iconic = IsIconic(cur).as_bool();
                if !reached_desktop && !iconic {
                    // At least one normal app window is visible above the desktop.
                    return false;
                }
                has_restorable_app = true;
            }
            match GetWindow(cur, GW_HWNDNEXT) {
                Ok(next) if !next.is_invalid() => cur = next,
                _ => break,
            }
        }
        reached_desktop && has_restorable_app
    }
}

/// Toggles Show Desktop / Restore Windows (Win + D), matching Windows Explorer's Show Desktop button.
pub fn show_desktop() {
    send_key_combo(&[VK_LWIN, VK_D]);
}

/// Opens a Windows ms-settings URI or executable.
pub fn open_uri(uri: &str) {
    let wide: Vec<u16> = Path::new(uri)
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

fn get_audio_endpoint() -> Option<IAudioEndpointVolume> {
    unsafe {
        let enumerator: IMMDeviceEnumerator =
            CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL).ok()?;
        let device = enumerator.GetDefaultAudioEndpoint(eRender, eConsole).ok()?;
        device.Activate::<IAudioEndpointVolume>(CLSCTX_ALL, None).ok()
    }
}

pub fn get_volume_state() -> VolumeState {
    if let Some(ep) = get_audio_endpoint() {
        unsafe {
            if let Ok(level) = ep.GetMasterVolumeLevelScalar() {
                let muted = ep.GetMute().map(|b| b.as_bool()).unwrap_or(false);
                return VolumeState {
                    percent: (level * 100.0).round().clamp(0.0, 100.0) as u8,
                    muted,
                    available: true,
                };
            }
        }
    }
    VolumeState {
        percent: 0,
        muted: false,
        available: false,
    }
}

use std::sync::{Mutex, OnceLock};
use std::time::Duration;

use windows::Win32::System::Com::{CoInitializeEx, CoUninitialize, COINIT_MULTITHREADED};

fn cached_io_status() -> &'static Mutex<(VolumeState, NetworkState)> {
    static CACHE: OnceLock<Mutex<(VolumeState, NetworkState)>> = OnceLock::new();
    CACHE.get_or_init(|| {
        let init_vol = get_volume_state();
        let init_net = NetworkState::Connected;
        let m = Mutex::new((init_vol, init_net));
        // Spawn a single lightweight background thread for out-of-proc COM polling
        // so NetworkListManager / Audio RPC never stalls the UI thread or WH_KEYBOARD_LL.
        // Reuse IMMDeviceEnumerator + INetworkListManager across ticks to avoid repeated CoCreateInstance churn.
        std::thread::spawn(|| unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
            let mut audio_enum: Option<IMMDeviceEnumerator> =
                CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL).ok();
            let mut net_mgr: Option<INetworkListManager> =
                CoCreateInstance(&NetworkListManager, None, CLSCTX_ALL).ok();
            loop {
                let vol = (|| {
                    if audio_enum.is_none() {
                        audio_enum = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL).ok();
                    }
                    let enumerator = audio_enum.as_ref()?;
                    let device = enumerator.GetDefaultAudioEndpoint(eRender, eConsole).ok()?;
                    let ep = device.Activate::<IAudioEndpointVolume>(CLSCTX_ALL, None).ok()?;
                    let level = ep.GetMasterVolumeLevelScalar().ok()?;
                    let muted = ep.GetMute().map(|b| b.as_bool()).unwrap_or(false);
                    Some(VolumeState {
                        percent: (level * 100.0).round().clamp(0.0, 100.0) as u8,
                        muted,
                        available: true,
                    })
                })()
                .unwrap_or_default();

                let net = {
                    if net_mgr.is_none() {
                        net_mgr = CoCreateInstance(&NetworkListManager, None, CLSCTX_ALL).ok();
                    }
                    match net_mgr
                        .as_ref()
                        .and_then(|mgr| mgr.IsConnectedToInternet().ok())
                    {
                        Some(b) if b.as_bool() => NetworkState::Connected,
                        Some(_) => NetworkState::Disconnected,
                        None => {
                            net_mgr = None;
                            NetworkState::Disconnected
                        }
                    }
                };

                if let Ok(mut g) = cached_io_status().lock() {
                    *g = (vol, net);
                }
                std::thread::sleep(Duration::from_millis(2000));
            }
            #[allow(unreachable_code)]
            CoUninitialize();
        });
        m
    })
}

pub fn toggle_volume_mute() {
    if let Some(ep) = get_audio_endpoint() {
        unsafe {
            if let Ok(muted) = ep.GetMute() {
                let next_muted = !muted.as_bool();
                if ep.SetMute(next_muted, std::ptr::null()).is_ok() {
                    if let Ok(mut g) = cached_io_status().lock() {
                        g.0.muted = next_muted;
                    }
                }
            }
        }
    }
}

pub fn set_volume_percent(percent: u8) {
    let clamped = percent.min(100);
    if let Some(ep) = get_audio_endpoint() {
        unsafe {
            let level = (clamped as f32) / 100.0;
            let _ = ep.SetMasterVolumeLevelScalar(level, std::ptr::null());
            if clamped > 0 {
                let _ = ep.SetMute(false, std::ptr::null());
            }
            if let Ok(mut g) = cached_io_status().lock() {
                g.0.percent = clamped;
                if clamped > 0 {
                    g.0.muted = false;
                }
                g.0.available = true;
            }
        }
    }
}

pub fn adjust_volume(delta_percent: i32) {
    if let Some(ep) = get_audio_endpoint() {
        unsafe {
            if let Ok(level) = ep.GetMasterVolumeLevelScalar() {
                let next = (level + (delta_percent as f32 / 100.0)).clamp(0.0, 1.0);
                let _ = ep.SetMasterVolumeLevelScalar(next, std::ptr::null());
                if next > 0.0 {
                    let _ = ep.SetMute(false, std::ptr::null());
                }
                if let Ok(mut g) = cached_io_status().lock() {
                    g.0.percent = (next * 100.0).round().clamp(0.0, 100.0) as u8;
                    if next > 0.0 {
                        g.0.muted = false;
                    }
                    g.0.available = true;
                }
            }
        }
    }
}

/// Returns None automatically on desktop PCs with no battery (zero clutter).
pub fn get_battery_state() -> Option<BatteryState> {
    unsafe {
        let mut sps = SYSTEM_POWER_STATUS::default();
        if GetSystemPowerStatus(&mut sps).is_ok() {
            // 128 = No system battery, 255 = Unknown
            if (sps.BatteryFlag & 128) != 0 || sps.BatteryLifePercent == 255 {
                return None;
            }
            return Some(BatteryState {
                percent: sps.BatteryLifePercent.min(100),
                charging: sps.ACLineStatus == 1,
            });
        }
    }
    None
}

pub fn get_clock(use_24h: bool) -> (String, String) {
    unsafe {
        let st = GetLocalTime();
        let time_str = if use_24h {
            format!("{:02}:{:02}", st.wHour, st.wMinute)
        } else {
            let (h12, suffix) = match st.wHour {
                0 => (12, "AM"),
                1..=11 => (st.wHour, "AM"),
                12 => (12, "PM"),
                h => (h - 12, "PM"),
            };
            format!("{}:{:02} {}", h12, st.wMinute, suffix)
        };
        let date_str = format!("{:02}/{:02}", st.wDay, st.wMonth);
        (time_str, date_str)
    }
}

pub fn poll_system_snapshot(use_24h: bool, tray_count: usize) -> SystemSnapshot {
    let (time_str, date_str) = get_clock(use_24h);
    let (volume, network) = cached_io_status()
        .lock()
        .map(|g| *g)
        .unwrap_or((VolumeState::default(), NetworkState::Connected));
    SystemSnapshot {
        volume,
        network,
        battery: get_battery_state(),
        tray_count,
        time_str,
        date_str,
    }
}

const CREATE_NO_WINDOW: u32 = 0x0800_0000;

#[derive(Clone, Copy, PartialEq, Eq)]
enum BrightnessState {
    Unknown,
    Supported(u8),
    Unsupported,
}

fn brightness_cache() -> &'static Mutex<BrightnessState> {
    static CACHE: OnceLock<Mutex<BrightnessState>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(BrightnessState::Unknown))
}

fn brightness_pending() -> &'static std::sync::atomic::AtomicI16 {
    static PENDING: std::sync::atomic::AtomicI16 = std::sync::atomic::AtomicI16::new(-1);
    &PENDING
}

fn brightness_writer_running() -> &'static std::sync::atomic::AtomicBool {
    static RUNNING: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
    &RUNNING
}

fn brightness_gen() -> &'static std::sync::atomic::AtomicU64 {
    static GEN: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    &GEN
}

pub fn brightness_generation() -> u64 {
    brightness_gen().load(std::sync::atomic::Ordering::SeqCst)
}

/// Sentinel `WPARAM` posted via `notify_msg` when WMI brightness is unsupported (e.g. external desktop monitor).
pub const BRIGHTNESS_UNSUPPORTED_WPARAM: usize = 0xFF;

fn brightness_notify_hwnd() -> &'static std::sync::atomic::AtomicIsize {
    static HWND_RAW: std::sync::atomic::AtomicIsize = std::sync::atomic::AtomicIsize::new(0);
    &HWND_RAW
}

fn brightness_notify_msg() -> &'static std::sync::atomic::AtomicU32 {
    static MSG: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
    &MSG
}

/// Returns `Some(true)` if WMI brightness is supported, `Some(false)` if known unsupported, or `None` while probing.
pub fn is_brightness_supported() -> Option<bool> {
    match brightness_cache().lock().ok().map(|g| *g) {
        Some(BrightnessState::Supported(_)) => Some(true),
        Some(BrightnessState::Unsupported) => Some(false),
        _ => None,
    }
}

/// Returns the last known display brightness (0..=100), kicking off a non-blocking WMI read once.
pub fn get_brightness_percent() -> Option<u8> {
    let state = brightness_cache()
        .lock()
        .ok()
        .map(|g| *g)
        .unwrap_or(BrightnessState::Unknown);
    static INIT_STARTED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
    if !INIT_STARTED.swap(true, std::sync::atomic::Ordering::SeqCst) {
        refresh_brightness_async_notify(None, 0);
    }
    match state {
        BrightnessState::Supported(v) => Some(v),
        _ => None,
    }
}

/// Refreshes cached display brightness on a background thread (single-flight, never blocks UI thread).
/// If `notify_hwnd` is provided and no newer user write superseded this read, posts `(notify_msg, pct, gen)`.
/// Skips querying if a brightness write is currently in flight or WMI brightness is known unsupported.
pub fn refresh_brightness_async_notify(notify_hwnd: Option<HWND>, notify_msg: u32) {
    use std::os::windows::process::CommandExt;
    use std::sync::atomic::Ordering;
    if is_brightness_supported() == Some(false) {
        if let Some(h) = notify_hwnd {
            if !h.is_invalid() && notify_msg != 0 {
                let g = brightness_gen().load(Ordering::SeqCst) as isize;
                unsafe {
                    let _ = PostMessageW(
                        h,
                        notify_msg,
                        WPARAM(BRIGHTNESS_UNSUPPORTED_WPARAM),
                        LPARAM(g),
                    );
                }
            }
        }
        return;
    }
    // Never race a WMI read against an active or queued WmiSetBrightness write
    if brightness_writer_running().load(Ordering::SeqCst)
        || brightness_pending().load(Ordering::SeqCst) >= 0
    {
        return;
    }
    if let Some(h) = notify_hwnd {
        if !h.is_invalid() && notify_msg != 0 {
            brightness_notify_msg().store(notify_msg, Ordering::SeqCst);
            brightness_notify_hwnd().store(h.0 as isize, Ordering::SeqCst);
        }
    }
    static IN_FLIGHT: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
    if IN_FLIGHT.swap(true, Ordering::SeqCst) {
        return;
    }
    let gen_before = brightness_gen().load(Ordering::SeqCst);
    std::thread::spawn(move || {
        let out = std::process::Command::new("powershell.exe")
            .args([
                "-NoProfile",
                "-NonInteractive",
                "-WindowStyle",
                "Hidden",
                "-Command",
                "(Get-CimInstance -Namespace root/WMI -ClassName WmiMonitorBrightness -ErrorAction SilentlyContinue | Select-Object -First 1).CurrentBrightness",
            ])
            .creation_flags(CREATE_NO_WINDOW)
            .output();
        if let Ok(o) = out {
            let s = String::from_utf8_lossy(&o.stdout);
            let parsed = s.trim().parse::<u8>().ok().map(|p| p.min(100));
            // Discard result if a user write started or completed while WMI was querying
            if brightness_gen().load(Ordering::SeqCst) == gen_before
                && !brightness_writer_running().load(Ordering::SeqCst)
                && brightness_pending().load(Ordering::SeqCst) < 0
            {
                let wp = match parsed {
                    Some(clamped) => {
                        if let Ok(mut g) = brightness_cache().lock() {
                            *g = BrightnessState::Supported(clamped);
                        }
                        Some(clamped as usize)
                    }
                    None if o.status.success() => {
                        if let Ok(mut g) = brightness_cache().lock() {
                            if *g == BrightnessState::Unknown {
                                *g = BrightnessState::Unsupported;
                            }
                        }
                        Some(BRIGHTNESS_UNSUPPORTED_WPARAM)
                    }
                    None => None,
                };
                if let Some(wval) = wp {
                    let hwnd_raw = brightness_notify_hwnd().swap(0, Ordering::SeqCst);
                    let msg = brightness_notify_msg().load(Ordering::SeqCst);
                    if hwnd_raw != 0 && msg != 0 {
                        unsafe {
                            let _ = PostMessageW(
                                HWND(hwnd_raw as *mut std::ffi::c_void),
                                msg,
                                WPARAM(wval),
                                LPARAM(gen_before as isize),
                            );
                        }
                    }
                }
            }
        }
        IN_FLIGHT.store(false, Ordering::SeqCst);
    });
}

/// Sets display brightness (0..=100) via WMI on a coalesced background thread so dragging stays smooth.
pub fn set_brightness_percent(percent: u8) {
    use std::os::windows::process::CommandExt;
    use std::sync::atomic::Ordering;
    if is_brightness_supported() == Some(false) {
        return;
    }
    let clamped = percent.min(100);
    brightness_gen().fetch_add(1, Ordering::SeqCst);
    if let Ok(mut g) = brightness_cache().lock() {
        *g = BrightnessState::Supported(clamped);
    }
    brightness_pending().store(clamped as i16, Ordering::SeqCst);
    if !brightness_writer_running().swap(true, Ordering::SeqCst) {
        std::thread::spawn(|| {
            loop {
                let target = brightness_pending().swap(-1, Ordering::SeqCst);
                if target < 0 {
                    brightness_writer_running().store(false, Ordering::SeqCst);
                    // Re-check in case a value arrived just before clearing running flag
                    if brightness_pending().load(Ordering::SeqCst) >= 0
                        && !brightness_writer_running().swap(true, Ordering::SeqCst)
                    {
                        continue;
                    }
                    break;
                }
                let cmd = format!(
                    "(Get-CimInstance -Namespace root/WMI -ClassName WmiMonitorBrightnessMethods -ErrorAction SilentlyContinue) | Invoke-CimMethod -MethodName WmiSetBrightness -Arguments @{{Timeout=1;Brightness={target}}} | Out-Null"
                );
                let _ = std::process::Command::new("powershell.exe")
                    .args([
                        "-NoProfile",
                        "-NonInteractive",
                        "-WindowStyle",
                        "Hidden",
                        "-Command",
                        &cmd,
                    ])
                    .creation_flags(CREATE_NO_WINDOW)
                    .output();
            }
        });
    }
}
