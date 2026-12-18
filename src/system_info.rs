use std::mem::size_of;
use std::os::windows::ffi::OsStrExt;
use std::path::Path;

use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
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
    FindWindowW, PostMessageW, SC_TASKLIST, SW_SHOW, WM_SYSCOMMAND,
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
        if let Ok(tray) = FindWindowW(w!("Shell_TrayWnd"), None) {
            if !tray.is_invalid() {
                let _ = PostMessageW(tray, WM_SYSCOMMAND, WPARAM(SC_TASKLIST as usize), LPARAM(0));
                return;
            }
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

/// Toggles Show Desktop / Restore Windows (Win + D).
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
        std::thread::spawn(|| unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
            loop {
                let vol = get_volume_state();
                let net = get_network_state();
                if let Ok(mut g) = cached_io_status().lock() {
                    *g = (vol, net);
                }
                std::thread::sleep(Duration::from_millis(1500));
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
                let _ = ep.SetMute(next_muted, std::ptr::null());
                if let Ok(mut g) = cached_io_status().lock() {
                    g.0.muted = next_muted;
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

pub fn get_network_state() -> NetworkState {
    unsafe {
        let Ok(mgr): Result<INetworkListManager, _> =
            CoCreateInstance(&NetworkListManager, None, CLSCTX_ALL)
        else {
            return NetworkState::Disconnected;
        };
        let connected = mgr
            .IsConnectedToInternet()
            .map(|b| b.as_bool())
            .unwrap_or(false);
        if connected {
            NetworkState::Connected
        } else {
            NetworkState::Disconnected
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
