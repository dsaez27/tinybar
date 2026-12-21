use std::collections::{HashMap, HashSet};
use std::ffi::c_void;
use std::mem::size_of;
use std::sync::atomic::{compiler_fence, Ordering};

use windows::core::{w, GUID, PCWSTR};
use windows::Devices::Radios::{Radio, RadioKind, RadioState};
use windows::Win32::Devices::Bluetooth::{
    BluetoothAuthenticateDeviceEx, BluetoothFindDeviceClose, BluetoothFindFirstDevice,
    BluetoothFindNextDevice, BluetoothRemoveDevice, BLUETOOTH_ADDRESS, BLUETOOTH_ADDRESS_0,
    BLUETOOTH_DEVICE_INFO, BLUETOOTH_DEVICE_SEARCH_PARAMS, MITMProtectionNotRequired,
};
use windows::Win32::Foundation::{BOOL, ERROR_NO_MORE_ITEMS, ERROR_SUCCESS, HANDLE, HLOCAL, LocalFree};
use windows::Win32::NetworkManagement::WiFi::{
    dot11_BSS_type_any, dot11_radio_state_off, dot11_radio_state_on, wlan_connection_mode_profile,
    wlan_interface_state_connected, wlan_intf_opcode_current_connection,
    wlan_intf_opcode_radio_state, WlanCloseHandle, WlanConnect, WlanDeleteProfile, WlanDisconnect,
    WlanEnumInterfaces, WlanFreeMemory, WlanGetAvailableNetworkList, WlanGetProfileList,
    WlanOpenHandle, WlanQueryInterface, WlanReasonCodeToString, WlanScan, WlanSetInterface,
    WlanSetProfile, WLAN_AVAILABLE_NETWORK_CONNECTED, WLAN_AVAILABLE_NETWORK_HAS_PROFILE,
    WLAN_AVAILABLE_NETWORK_LIST, WLAN_CONNECTION_ATTRIBUTES, WLAN_CONNECTION_PARAMETERS,
    WLAN_INTERFACE_INFO_LIST, WLAN_PHY_RADIO_STATE, WLAN_PROFILE_INFO_LIST, WLAN_PROFILE_USER,
    WLAN_RADIO_STATE,
};
use windows::Win32::System::Com::{CoInitializeEx, CoUninitialize, COINIT_MULTITHREADED};
use windows::Win32::System::Power::{
    GetSystemPowerStatus, PowerEnumerate, PowerGetActiveScheme, PowerReadFriendlyName,
    PowerSetActiveScheme, ACCESS_SCHEME, SYSTEM_POWER_STATUS,
};
use windows::Win32::System::Registry::{
    RegCloseKey, RegOpenKeyExW, RegQueryValueExW, RegSetValueExW, HKEY, HKEY_CURRENT_USER,
    HKEY_LOCAL_MACHINE, KEY_READ, KEY_SET_VALUE, REG_BINARY, REG_DWORD, REG_VALUE_TYPE,
};
use windows::Win32::UI::WindowsAndMessaging::FindWindowW;

/// Securely overwrites a `String`'s heap buffer with zeros before clearing its length.
pub fn zeroize_string(s: &mut String) {
    // SAFETY: writing 0u8 over `Vec<u8>` bytes produces valid empty/NUL UTF-8 before `clear()`.
    unsafe {
        let vec = s.as_mut_vec();
        for b in vec.iter_mut() {
            std::ptr::write_volatile(b, 0);
        }
        compiler_fence(Ordering::SeqCst);
        vec.clear();
    }
}

fn zeroize_u16_slice(buf: &mut [u16]) {
    for c in buf.iter_mut() {
        // SAFETY: `c` is a valid mutable reference to an element of `buf`.
        unsafe {
            std::ptr::write_volatile(c, 0);
        }
    }
    compiler_fence(Ordering::SeqCst);
}

struct WlanHandle(HANDLE);

impl WlanHandle {
    fn open() -> Result<Self, u32> {
        let mut negotiated: u32 = 0;
        let mut handle = HANDLE::default();
        let rc = unsafe { WlanOpenHandle(2, None, &mut negotiated, &mut handle) };
        if rc == 0 && !handle.is_invalid() {
            Ok(Self(handle))
        } else {
            Err(rc)
        }
    }
}

impl Drop for WlanHandle {
    fn drop(&mut self) {
        if !self.0.is_invalid() {
            unsafe {
                let _ = WlanCloseHandle(self.0, None);
            }
        }
    }
}

struct WlanMem<T>(*mut T);

impl<T> Drop for WlanMem<T> {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe {
                WlanFreeMemory(self.0 as *const c_void);
            }
        }
    }
}

unsafe fn enumerate_wlan_guids(handle: HANDLE) -> Vec<GUID> {
    let mut list_ptr: *mut WLAN_INTERFACE_INFO_LIST = std::ptr::null_mut();
    if WlanEnumInterfaces(handle, None, &mut list_ptr) != 0 || list_ptr.is_null() {
        return Vec::new();
    }
    let _mem = WlanMem(list_ptr);
    let count = (*list_ptr).dwNumberOfItems as usize;
    let base = (*list_ptr).InterfaceInfo.as_ptr();
    (0..count).map(|i| (*base.add(i)).InterfaceGuid).collect()
}

unsafe fn query_connected_ssid(handle: HANDLE, guid: &GUID) -> Option<String> {
    let mut data_size: u32 = 0;
    let mut data_ptr: *mut c_void = std::ptr::null_mut();
    if WlanQueryInterface(
        handle,
        guid,
        wlan_intf_opcode_current_connection,
        None,
        &mut data_size,
        &mut data_ptr,
        None,
    ) != 0
        || data_ptr.is_null()
        || (data_size as usize) < size_of::<WLAN_CONNECTION_ATTRIBUTES>()
    {
        if !data_ptr.is_null() {
            WlanFreeMemory(data_ptr);
        }
        return None;
    }
    let _mem = WlanMem(data_ptr);
    let attrs = &*(data_ptr as *const WLAN_CONNECTION_ATTRIBUTES);
    if attrs.isState != wlan_interface_state_connected {
        return None;
    }
    let raw = &attrs.wlanAssociationAttributes.dot11Ssid;
    let len = (raw.uSSIDLength as usize).min(raw.ucSSID.len());
    let ssid = String::from_utf8_lossy(&raw.ucSSID[..len]).trim().to_string();
    if ssid.is_empty() {
        None
    } else {
        Some(ssid)
    }
}

/// Returns the currently connected Wi-Fi SSID via `wlanapi.dll` without launching child processes.
pub fn connected_wifi_ssid() -> Option<String> {
    let wlan = WlanHandle::open().ok()?;
    unsafe {
        for guid in enumerate_wlan_guids(wlan.0) {
            if let Some(ssid) = query_connected_ssid(wlan.0, &guid) {
                return Some(ssid);
            }
        }
    }
    None
}

/// Returns `true` if any WLAN interface has software radio enabled.
pub fn is_wifi_radio_on() -> bool {
    let Ok(wlan) = WlanHandle::open() else {
        return false;
    };
    unsafe {
        for guid in enumerate_wlan_guids(wlan.0) {
            let mut data_size: u32 = 0;
            let mut data_ptr: *mut c_void = std::ptr::null_mut();
            if WlanQueryInterface(
                wlan.0,
                &guid,
                wlan_intf_opcode_radio_state,
                None,
                &mut data_size,
                &mut data_ptr,
                None,
            ) == 0
                && !data_ptr.is_null()
            {
                let _mem = WlanMem(data_ptr);
                if (data_size as usize) >= size_of::<u32>() {
                    let rs = &*(data_ptr as *const WLAN_RADIO_STATE);
                    let count = (rs.dwNumberOfPhys as usize).min(rs.PhyRadioState.len());
                    for phy in &rs.PhyRadioState[..count] {
                        if phy.dot11SoftwareRadioState == dot11_radio_state_on {
                            return true;
                        }
                    }
                }
            }
        }
    }
    false
}

/// Enables or disables the Wi-Fi software radio natively via `WlanSetInterface`.
pub fn set_wifi_radio(enable: bool) -> Result<(), String> {
    let wlan = WlanHandle::open().map_err(|e| format!("Error abriendo Wi-Fi (0x{e:X})"))?;
    let guids = unsafe { enumerate_wlan_guids(wlan.0) };
    if guids.is_empty() {
        return Err("No hay adaptador Wi-Fi disponible".to_string());
    }
    let target = if enable {
        dot11_radio_state_on
    } else {
        dot11_radio_state_off
    };
    let mut updated = false;
    unsafe {
        for guid in &guids {
            let mut phy_count = 1_u32;
            let mut data_size: u32 = 0;
            let mut data_ptr: *mut c_void = std::ptr::null_mut();
            if WlanQueryInterface(
                wlan.0,
                guid,
                wlan_intf_opcode_radio_state,
                None,
                &mut data_size,
                &mut data_ptr,
                None,
            ) == 0
                && !data_ptr.is_null()
            {
                let _mem = WlanMem(data_ptr);
                if (data_size as usize) >= size_of::<u32>() {
                    let rs = &*(data_ptr as *const WLAN_RADIO_STATE);
                    phy_count = rs.dwNumberOfPhys.clamp(1, 64);
                }
            }
            for phy_idx in 0..phy_count {
                let state = WLAN_PHY_RADIO_STATE {
                    dwPhyIndex: phy_idx,
                    dot11SoftwareRadioState: target,
                    dot11HardwareRadioState: Default::default(),
                };
                if WlanSetInterface(
                    wlan.0,
                    guid,
                    wlan_intf_opcode_radio_state,
                    size_of::<WLAN_PHY_RADIO_STATE>() as u32,
                    &state as *const _ as *const c_void,
                    None,
                ) == 0
                {
                    updated = true;
                }
            }
        }
    }
    if updated {
        Ok(())
    } else {
        Err("No se pudo cambiar el estado del Wi-Fi".to_string())
    }
}

fn wide_z_to_string(buf: &[u16]) -> String {
    let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    String::from_utf16_lossy(&buf[..end]).trim().to_string()
}

/// Triggers an active hardware Wi-Fi scan via `wlanapi.dll!WlanScan`.
pub fn trigger_wlan_scan() -> bool {
    let Ok(wlan) = WlanHandle::open() else {
        return false;
    };
    unsafe {
        let guids = enumerate_wlan_guids(wlan.0);
        let mut triggered = false;
        for guid in &guids {
            if WlanScan(wlan.0, guid, None, None, None) == 0 {
                triggered = true;
            }
        }
        triggered
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WifiNetwork {
    pub ssid: String,
    pub signal: u8,
    pub secured: bool,
    pub connected: bool,
    pub saved: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BtDevice {
    pub name: String,
    pub address: u64,
    pub connected: bool,
    pub authenticated: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PowerPlan {
    pub guid: String,
    pub name: String,
    pub active: bool,
}

#[allow(dead_code)]
fn parse_connected_ssid(interfaces_out: &str) -> String {
    for line in interfaces_out.lines() {
        let trimmed = line.trim();
        let lower = trimmed.to_lowercase();
        if (lower.starts_with("ssid") && !lower.starts_with("bssid"))
            && trimmed.contains(':')
        {
            if let Some((_, val)) = trimmed.split_once(':') {
                let s = val.trim();
                if !s.is_empty() {
                    return s.to_string();
                }
            }
        }
    }
    String::new()
}

#[allow(dead_code)]
fn parse_saved_profiles(profiles_out: &str) -> HashSet<String> {
    let mut set = HashSet::new();
    for line in profiles_out.lines() {
        let trimmed = line.trim();
        let lower = trimmed.to_lowercase();
        if (lower.contains("all user profile")
            || lower.contains("current user profile")
            || lower.contains("perfil de todos los usuarios")
            || lower.contains("perfil de usuario actual"))
            && trimmed.contains(':')
        {
            if let Some((_, val)) = trimmed.split_once(':') {
                let s = val.trim();
                if !s.is_empty() {
                    // Preserve exact case because Wi-Fi SSIDs are case-sensitive.
                    set.insert(s.to_string());
                }
            }
        }
    }
    set
}

#[allow(dead_code)]
pub fn parse_netsh_networks(
    output: &str,
    connected_ssid: &str,
    saved_profiles: &HashSet<String>,
) -> Vec<WifiNetwork> {
    let mut by_ssid: std::collections::HashMap<String, WifiNetwork> =
        std::collections::HashMap::new();
    let mut cur_ssid: Option<String> = None;
    let mut cur_secured = true;
    let mut cur_signal: u8 = 0;

    let flush = |ssid_opt: &mut Option<String>,
                 secured: bool,
                 signal: u8,
                 map: &mut std::collections::HashMap<String, WifiNetwork>| {
        if let Some(ssid) = ssid_opt.take() {
            if ssid.is_empty() {
                return;
            }
            let connected = !connected_ssid.is_empty() && ssid == connected_ssid;
            let saved = connected || saved_profiles.contains(&ssid);
            match map.get_mut(&ssid) {
                Some(existing) => {
                    if signal > existing.signal {
                        existing.signal = signal;
                    }
                    existing.secured = existing.secured || secured;
                    existing.connected = existing.connected || connected;
                    existing.saved = existing.saved || saved;
                }
                None => {
                    map.insert(
                        ssid.clone(),
                        WifiNetwork {
                            ssid,
                            signal,
                            secured,
                            connected,
                            saved,
                        },
                    );
                }
            }
        }
    };

    for line in output.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let lower = trimmed.to_lowercase();
        if lower.starts_with("ssid ") && trimmed.contains(':') {
            flush(&mut cur_ssid, cur_secured, cur_signal, &mut by_ssid);
            cur_secured = true;
            cur_signal = 0;
            if let Some((_, val)) = trimmed.split_once(':') {
                let s = val.trim();
                if !s.is_empty() {
                    cur_ssid = Some(s.to_string());
                }
            }
        } else if (lower.starts_with("authentication") || lower.starts_with("autenticaci"))
            && trimmed.contains(':')
        {
            if let Some((_, val)) = trimmed.split_once(':') {
                let v = val.trim().to_lowercase();
                cur_secured = !(v == "open" || v == "abierta" || v == "none");
            }
        } else if (lower.starts_with("signal") || (lower.starts_with("se") && lower.contains("al")))
            && trimmed.contains(':')
        {
            if let Some((_, val)) = trimmed.split_once(':') {
                let digits: String = val.chars().filter(|c| c.is_ascii_digit()).collect();
                if let Ok(pct) = digits.parse::<u8>() {
                    cur_signal = cur_signal.max(pct.min(100));
                }
            }
        }
    }
    flush(&mut cur_ssid, cur_secured, cur_signal, &mut by_ssid);

    if !connected_ssid.is_empty() && !by_ssid.contains_key(connected_ssid) {
        by_ssid.insert(
            connected_ssid.to_string(),
            WifiNetwork {
                ssid: connected_ssid.to_string(),
                signal: 100,
                secured: true,
                connected: true,
                saved: true,
            },
        );
    }

    let mut list: Vec<WifiNetwork> = by_ssid.into_values().collect();
    list.sort_by(|a, b| {
        b.connected
            .cmp(&a.connected)
            .then_with(|| b.saved.cmp(&a.saved))
            .then_with(|| b.signal.cmp(&a.signal))
            .then_with(|| a.ssid.to_lowercase().cmp(&b.ssid.to_lowercase()))
    });
    list
}

/// Reads available & saved Wi-Fi networks natively via `wlanapi.dll` (0 child processes).
pub fn scan_wifi_networks_cached() -> Vec<WifiNetwork> {
    let Ok(wlan) = WlanHandle::open() else {
        return Vec::new();
    };
    let mut by_ssid: HashMap<String, WifiNetwork> = HashMap::new();
    unsafe {
        let guids = enumerate_wlan_guids(wlan.0);
        for guid in &guids {
            let connected_ssid = query_connected_ssid(wlan.0, guid).unwrap_or_default();

            let mut saved_profiles: HashSet<String> = HashSet::new();
            let mut prof_ptr: *mut WLAN_PROFILE_INFO_LIST = std::ptr::null_mut();
            if WlanGetProfileList(wlan.0, guid, None, &mut prof_ptr) == 0 && !prof_ptr.is_null() {
                let _pmem = WlanMem(prof_ptr);
                let pcount = (*prof_ptr).dwNumberOfItems as usize;
                let pbase = (*prof_ptr).ProfileInfo.as_ptr();
                for i in 0..pcount {
                    let name = wide_z_to_string(&(*pbase.add(i)).strProfileName);
                    if !name.is_empty() {
                        saved_profiles.insert(name);
                    }
                }
            }

            let mut net_ptr: *mut WLAN_AVAILABLE_NETWORK_LIST = std::ptr::null_mut();
            if WlanGetAvailableNetworkList(wlan.0, guid, 0, None, &mut net_ptr) == 0
                && !net_ptr.is_null()
            {
                let _nmem = WlanMem(net_ptr);
                let ncount = (*net_ptr).dwNumberOfItems as usize;
                let nbase = (*net_ptr).Network.as_ptr();
                for i in 0..ncount {
                    let net = &*nbase.add(i);
                    let len = (net.dot11Ssid.uSSIDLength as usize).min(net.dot11Ssid.ucSSID.len());
                    let ssid = String::from_utf8_lossy(&net.dot11Ssid.ucSSID[..len])
                        .trim()
                        .to_string();
                    if ssid.is_empty() {
                        continue;
                    }
                    let signal = (net.wlanSignalQuality as u8).min(100);
                    let secured = net.bSecurityEnabled.as_bool();
                    let connected = (net.dwFlags & WLAN_AVAILABLE_NETWORK_CONNECTED) != 0
                        || ssid == connected_ssid;
                    let saved = (net.dwFlags & WLAN_AVAILABLE_NETWORK_HAS_PROFILE) != 0
                        || saved_profiles.contains(&ssid);

                    let entry = by_ssid.entry(ssid.clone()).or_insert(WifiNetwork {
                        ssid,
                        signal,
                        secured,
                        connected,
                        saved,
                    });
                    entry.signal = entry.signal.max(signal);
                    entry.secured |= secured;
                    entry.connected |= connected;
                    entry.saved |= saved;
                }
            }

            if !connected_ssid.is_empty() && !by_ssid.contains_key(&connected_ssid) {
                by_ssid.insert(
                    connected_ssid.clone(),
                    WifiNetwork {
                        ssid: connected_ssid,
                        signal: 100,
                        secured: true,
                        connected: true,
                        saved: true,
                    },
                );
            }
        }
    }

    let mut list: Vec<WifiNetwork> = by_ssid.into_values().collect();
    list.sort_by(|a, b| {
        b.connected
            .cmp(&a.connected)
            .then_with(|| b.saved.cmp(&a.saved))
            .then_with(|| b.signal.cmp(&a.signal))
            .then_with(|| a.ssid.to_lowercase().cmp(&b.ssid.to_lowercase()))
    });
    list
}

#[allow(dead_code)]
pub fn scan_wifi_networks() -> Vec<WifiNetwork> {
    if trigger_wlan_scan() {
        std::thread::sleep(std::time::Duration::from_millis(1400));
    }
    scan_wifi_networks_cached()
}

fn xml_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            _ => out.push(c),
        }
    }
    out
}

pub fn build_wifi_profile_xml(ssid: &str, password: Option<&str>) -> String {
    let ssid_esc = xml_escape(ssid);
    let hex: String = ssid.as_bytes().iter().map(|b| format!("{b:02X}")).collect();
    if let Some(pw) = password {
        let pw_esc = xml_escape(pw);
        format!(
            r#"<?xml version="1.0"?>
<WLANProfile xmlns="http://www.microsoft.com/networking/WLAN/profile/v1">
  <name>{ssid_esc}</name>
  <SSIDConfig><SSID><hex>{hex}</hex><name>{ssid_esc}</name></SSID></SSIDConfig>
  <connectionType>ESS</connectionType>
  <connectionMode>auto</connectionMode>
  <MSM><security>
    <authEncryption><authentication>WPA2PSK</authentication><encryption>AES</encryption><useOneX>false</useOneX></authEncryption>
    <sharedKey><keyType>passPhrase</keyType><protected>false</protected><keyMaterial>{pw_esc}</keyMaterial></sharedKey>
  </security></MSM>
</WLANProfile>"#
        )
    } else {
        format!(
            r#"<?xml version="1.0"?>
<WLANProfile xmlns="http://www.microsoft.com/networking/WLAN/profile/v1">
  <name>{ssid_esc}</name>
  <SSIDConfig><SSID><hex>{hex}</hex><name>{ssid_esc}</name></SSID></SSIDConfig>
  <connectionType>ESS</connectionType>
  <connectionMode>manual</connectionMode>
  <MSM><security>
    <authEncryption><authentication>open</authentication><encryption>none</encryption><useOneX>false</useOneX></authEncryption>
  </security></MSM>
</WLANProfile>"#
        )
    }
}

fn format_wlan_reason(reason: u32) -> String {
    if reason == 0 {
        return String::new();
    }
    let buf = [0u16; 256];
    let rc = unsafe { WlanReasonCodeToString(reason, &buf, None) };
    if rc == 0 {
        wide_z_to_string(&buf)
    } else {
        format!("código {reason}")
    }
}

pub fn connect_wifi(ssid: &str, password: Option<&str>, create_open_profile: bool) -> Result<String, String> {
    let wlan = WlanHandle::open().map_err(|e| format!("Error abriendo Wi-Fi (0x{e:X})"))?;
    let guids = unsafe { enumerate_wlan_guids(wlan.0) };
    let Some(guid) = guids.first().copied() else {
        return Err("No hay adaptador Wi-Fi disponible".to_string());
    };

    if password.is_some() || create_open_profile {
        let mut xml = build_wifi_profile_xml(ssid, password);
        let mut xml_w: Vec<u16> = xml.encode_utf16().chain(std::iter::once(0)).collect();
        zeroize_string(&mut xml);
        let mut reason: u32 = 0;
        let rc = unsafe {
            WlanSetProfile(
                wlan.0,
                &guid,
                WLAN_PROFILE_USER,
                PCWSTR(xml_w.as_ptr()),
                None,
                BOOL(1),
                None,
                &mut reason,
            )
        };
        zeroize_u16_slice(&mut xml_w);
        if rc != 0 {
            let r = format_wlan_reason(reason);
            return Err(if r.is_empty() {
                format!("Error agregando perfil Wi-Fi ({rc})")
            } else {
                r
            });
        }
    }

    let ssid_w: Vec<u16> = ssid.encode_utf16().chain(std::iter::once(0)).collect();
    let params = WLAN_CONNECTION_PARAMETERS {
        wlanConnectionMode: wlan_connection_mode_profile,
        strProfile: PCWSTR(ssid_w.as_ptr()),
        pDot11Ssid: std::ptr::null_mut(),
        pDesiredBssidList: std::ptr::null_mut(),
        dot11BssType: dot11_BSS_type_any,
        dwFlags: 0,
    };
    let rc = unsafe { WlanConnect(wlan.0, &guid, &params, None) };
    if rc != 0 {
        return Err(format!("No se pudo conectar a la red ({rc})"));
    }

    // Verify Windows actually connected to this SSID rather than trusting WlanConnect rc == 0.
    for _ in 0..14 {
        std::thread::sleep(std::time::Duration::from_millis(250));
        if let Some(cur) = unsafe { query_connected_ssid(wlan.0, &guid) } {
            if cur == ssid {
                return Ok(format!("Conectado a {ssid}"));
            }
        }
    }
    Err("Clave incorrecta o red fuera de alcance".to_string())
}

pub fn forget_wifi(ssid: &str) -> Result<(), String> {
    let wlan = WlanHandle::open().map_err(|e| format!("Error al olvidar red ({e})"))?;
    let guids = unsafe { enumerate_wlan_guids(wlan.0) };
    let ssid_w: Vec<u16> = ssid.encode_utf16().chain(std::iter::once(0)).collect();
    let mut deleted = false;
    for guid in &guids {
        let rc = unsafe { WlanDeleteProfile(wlan.0, guid, PCWSTR(ssid_w.as_ptr()), None) };
        if rc == 0 {
            deleted = true;
        }
    }
    if deleted {
        Ok(())
    } else {
        Err("No se pudo olvidar el perfil".to_string())
    }
}

pub fn disconnect_wifi() -> Result<(), String> {
    let wlan = WlanHandle::open().map_err(|e| format!("Error al desconectar ({e})"))?;
    let guids = unsafe { enumerate_wlan_guids(wlan.0) };
    let mut ok = false;
    for guid in &guids {
        if unsafe { WlanDisconnect(wlan.0, guid, None) } == 0 {
            ok = true;
        }
    }
    if ok {
        Ok(())
    } else {
        Err("No se pudo desconectar".to_string())
    }
}

#[allow(dead_code)]
pub fn parse_bt_lines(text: &str) -> Vec<BtDevice> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let (status, name) = match trimmed.split_once('|') {
            Some((s, n)) => (s.trim(), n.trim()),
            None => continue,
        };
        if name.is_empty() {
            continue;
        }
        let lower = name.to_lowercase();
        if lower.contains("enumerator")
            || lower.contains("enumerador")
            || lower.contains("radio")
            || lower.contains("adapter")
            || lower.contains("adaptador")
            || lower.contains("rfcomm")
            || lower.contains("transport")
            || lower.contains("transporte")
            || lower.contains("generic")
            || lower.contains("bluetooth le")
            || lower.contains("avrcp")
            || lower.contains("service")
        {
            continue;
        }
        if seen.insert(lower) {
            out.push(BtDevice {
                name: name.to_string(),
                address: 0,
                connected: status.eq_ignore_ascii_case("ok"),
                authenticated: true,
            });
        }
    }
    out.sort_by(|a, b| {
        b.connected
            .cmp(&a.connected)
            .then_with(|| b.authenticated.cmp(&a.authenticated))
            .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
    });
    out
}

fn find_bt_devices(issue_inquiry: bool, timeout_mult: u8) -> Vec<BtDevice> {
    let mut seen_addr: HashSet<u64> = HashSet::new();
    let mut seen_name: HashSet<String> = HashSet::new();
    let mut out = Vec::new();
    let params = BLUETOOTH_DEVICE_SEARCH_PARAMS {
        dwSize: size_of::<BLUETOOTH_DEVICE_SEARCH_PARAMS>() as u32,
        fReturnAuthenticated: BOOL(1),
        fReturnRemembered: BOOL(1),
        fReturnUnknown: BOOL(if issue_inquiry { 1 } else { 0 }),
        fReturnConnected: BOOL(1),
        fIssueInquiry: BOOL(if issue_inquiry { 1 } else { 0 }),
        cTimeoutMultiplier: timeout_mult,
        hRadio: HANDLE::default(),
    };
    let mut info = BLUETOOTH_DEVICE_INFO {
        dwSize: size_of::<BLUETOOTH_DEVICE_INFO>() as u32,
        ..Default::default()
    };
    unsafe {
        if let Ok(find) = BluetoothFindFirstDevice(&params, &mut info) {
            loop {
                let name = wide_z_to_string(&info.szName);
                let addr = info.Address.Anonymous.ullLong;
                let fresh_addr = addr == 0 || seen_addr.insert(addr);
                let fresh_name = !name.is_empty() && seen_name.insert(name.to_lowercase());
                if fresh_addr && fresh_name {
                    out.push(BtDevice {
                        name,
                        address: addr,
                        connected: info.fConnected.as_bool(),
                        authenticated: info.fAuthenticated.as_bool(),
                    });
                }
                if BluetoothFindNextDevice(find, &mut info).is_err() {
                    break;
                }
            }
            let _ = BluetoothFindDeviceClose(find);
        }
    }
    out.sort_by(|a, b| {
        b.connected
            .cmp(&a.connected)
            .then_with(|| b.authenticated.cmp(&a.authenticated))
            .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
    });
    out
}

/// Fast scan returning currently paired/connected Bluetooth devices.
pub fn scan_bt_devices() -> Vec<BtDevice> {
    find_bt_devices(false, 0)
}

/// Active Bluetooth inquiry (~3.8 s) returning paired, remembered, and nearby discoverable devices.
pub fn discover_bt_devices() -> Vec<BtDevice> {
    find_bt_devices(true, 3)
}

/// Pairs with a discovered Bluetooth device using Windows' native authentication helper.
pub fn pair_bt_device(address: u64) -> Result<(), String> {
    if address == 0 {
        return Err("Dirección Bluetooth inválida".to_string());
    }
    let mut info = BLUETOOTH_DEVICE_INFO {
        dwSize: size_of::<BLUETOOTH_DEVICE_INFO>() as u32,
        Address: BLUETOOTH_ADDRESS {
            Anonymous: BLUETOOTH_ADDRESS_0 { ullLong: address },
        },
        ..Default::default()
    };
    let rc = unsafe {
        BluetoothAuthenticateDeviceEx(None, None, &mut info, None, MITMProtectionNotRequired)
    };
    if rc == ERROR_SUCCESS.0 || rc == ERROR_NO_MORE_ITEMS.0 {
        Ok(())
    } else {
        Err(format!("No se pudo emparejar (código {rc})"))
    }
}

/// Unpairs/removes a paired Bluetooth device from Windows.
pub fn remove_bt_device(address: u64) -> Result<(), String> {
    if address == 0 {
        return Err("Dirección Bluetooth inválida".to_string());
    }
    let addr = BLUETOOTH_ADDRESS {
        Anonymous: BLUETOOTH_ADDRESS_0 { ullLong: address },
    };
    let rc = unsafe { BluetoothRemoveDevice(&addr) };
    if rc == ERROR_SUCCESS.0 {
        Ok(())
    } else {
        Err(format!("No se pudo quitar el dispositivo (código {rc})"))
    }
}

#[allow(dead_code)]
pub fn parse_powercfg_list(output: &str) -> Vec<PowerPlan> {
    let mut plans = Vec::new();
    for line in output.lines() {
        let trimmed = line.trim();
        if !trimmed.to_uppercase().contains("GUID") {
            continue;
        }
        let active = trimmed.ends_with('*');
        let Some((_, rest)) = trimmed.split_once(':') else {
            continue;
        };
        let Some((guid_part, name_part)) = rest.split_once('(') else {
            continue;
        };
        let guid = guid_part.trim().to_string();
        let name = name_part
            .trim_end_matches('*')
            .trim()
            .trim_end_matches(')')
            .trim()
            .to_string();
        if !guid.is_empty() && !name.is_empty() {
            plans.push(PowerPlan { guid, name, active });
        }
    }
    plans
}

const GUID_POWER_SAVER: GUID = GUID::from_u128(0xa1841308_3541_4fab_bc81_f71556f20b4a);
const GUID_BALANCED: GUID = GUID::from_u128(0x381b4222_f694_41f0_9685_ff5bb260df2e);

fn format_guid(g: &GUID) -> String {
    format!(
        "{:08x}-{:04x}-{:04x}-{:02x}{:02x}-{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}",
        g.data1,
        g.data2,
        g.data3,
        g.data4[0],
        g.data4[1],
        g.data4[2],
        g.data4[3],
        g.data4[4],
        g.data4[5],
        g.data4[6],
        g.data4[7]
    )
}

fn parse_guid_str(s: &str) -> Option<GUID> {
    let hex: String = s.trim().trim_matches(|c| c == '{' || c == '}').replace('-', "");
    if hex.len() != 32 {
        return None;
    }
    u128::from_str_radix(&hex, 16).ok().map(GUID::from_u128)
}

unsafe fn read_power_scheme_name(guid: &GUID) -> String {
    let mut size: u32 = 0;
    let _ = PowerReadFriendlyName(None, Some(guid), None, None, None, &mut size);
    if !(2..=4096).contains(&size) {
        return String::new();
    }
    let mut buf = vec![0u8; size as usize];
    if PowerReadFriendlyName(
        None,
        Some(guid),
        None,
        None,
        Some(buf.as_mut_ptr()),
        &mut size,
    ) == ERROR_SUCCESS
    {
        let u16s: Vec<u16> = buf[..(size as usize).min(buf.len())]
            .as_chunks::<2>()
            .0
            .iter()
            .map(|c| u16::from_le_bytes([c[0], c[1]]))
            .collect();
        return wide_z_to_string(&u16s);
    }
    String::new()
}

unsafe fn active_power_scheme_guid() -> Option<GUID> {
    let mut ptr: *mut GUID = std::ptr::null_mut();
    if PowerGetActiveScheme(None, &mut ptr) == ERROR_SUCCESS && !ptr.is_null() {
        let g = *ptr;
        let _ = LocalFree(HLOCAL(ptr as *mut c_void));
        Some(g)
    } else {
        None
    }
}

/// Returns `(active_plan_name, is_power_saver_active)` natively via `powrprof.dll` (0 child processes).
pub fn active_power_plan_info() -> (String, bool) {
    unsafe {
        let mut sps = SYSTEM_POWER_STATUS::default();
        let flag_on = GetSystemPowerStatus(&mut sps).is_ok() && sps.SystemStatusFlag != 0;
        let Some(active) = active_power_scheme_guid() else {
            return (
                if flag_on { "Ahorro".to_string() } else { "Equilibrado".to_string() },
                flag_on,
            );
        };
        let name = read_power_scheme_name(&active);
        let is_saver = active == GUID_POWER_SAVER || flag_on;
        let display = if name.is_empty() {
            if is_saver { "Ahorro".to_string() } else { "Equilibrado".to_string() }
        } else {
            name
        };
        (display, is_saver)
    }
}

/// Toggles between Power Saver and Balanced plans natively via `PowerSetActiveScheme`.
pub fn toggle_power_saver() -> bool {
    unsafe {
        let cur = active_power_scheme_guid();
        let next = if cur == Some(GUID_POWER_SAVER) {
            GUID_BALANCED
        } else {
            GUID_POWER_SAVER
        };
        PowerSetActiveScheme(None, Some(&next)) == ERROR_SUCCESS
    }
}

pub fn list_power_plans() -> Vec<PowerPlan> {
    let mut plans = Vec::new();
    unsafe {
        let active = active_power_scheme_guid();
        let mut idx: u32 = 0;
        loop {
            let mut guid = GUID::default();
            let mut size = size_of::<GUID>() as u32;
            let rc = PowerEnumerate(
                None,
                None,
                None,
                ACCESS_SCHEME,
                idx,
                Some(&mut guid as *mut GUID as *mut u8),
                &mut size,
            );
            if rc != ERROR_SUCCESS {
                break;
            }
            let name = read_power_scheme_name(&guid);
            if !name.is_empty() {
                plans.push(PowerPlan {
                    guid: format_guid(&guid),
                    name,
                    active: active == Some(guid),
                });
            }
            idx += 1;
            if idx > 64 {
                break;
            }
        }
    }
    plans
}

pub fn set_power_plan(guid_str: &str) -> bool {
    let Some(guid) = parse_guid_str(guid_str) else {
        return false;
    };
    unsafe { PowerSetActiveScheme(None, Some(&guid)) == ERROR_SUCCESS }
}

const NIGHT_LIGHT_REG_PATH: PCWSTR = w!(
    "Software\\Microsoft\\Windows\\CurrentVersion\\CloudStore\\Store\\DefaultAccount\\Current\\default$windows.data.bluelightreduction.bluelightreductionstate\\windows.data.bluelightreduction.bluelightreductionstate"
);

pub fn is_night_light_blob_on(data: &[u8]) -> bool {
    data.len() > 24 && data[18] == 0x15 && data[23] == 0x10 && data[24] == 0x00
}

/// Flips the Windows 10/11 Night Light CloudStore binary payload and returns `(new_blob, new_is_on)`.
pub fn toggle_night_light_blob(data: &[u8]) -> Option<(Vec<u8>, bool)> {
    if data.len() < 25 {
        return None;
    }
    let currently_on = is_night_light_blob_on(data);
    let mut out = if currently_on {
        let mut v = Vec::with_capacity(data.len().saturating_sub(2));
        v.extend_from_slice(&data[..23]);
        v.extend_from_slice(&data[25..]);
        if v.len() > 18 {
            v[18] = 0x13;
        }
        v
    } else {
        let mut v = Vec::with_capacity(data.len() + 2);
        v.extend_from_slice(&data[..23]);
        v.extend_from_slice(&[0x10, 0x00]);
        v.extend_from_slice(&data[23..]);
        if v.len() > 18 {
            v[18] = 0x15;
        }
        v
    };

    // Bump the CloudStore protobuf timestamp bytes [10..15] so the Shell notices the update.
    for byte in out.iter_mut().take(15).skip(10) {
        if *byte < 0xFF {
            *byte = byte.wrapping_add(1);
            break;
        }
        *byte = 0x01;
    }
    Some((out, !currently_on))
}

unsafe fn read_night_light_blob() -> Option<Vec<u8>> {
    let mut hkey = HKEY::default();
    if RegOpenKeyExW(HKEY_CURRENT_USER, NIGHT_LIGHT_REG_PATH, 0, KEY_READ, &mut hkey).is_err() {
        return None;
    }
    let mut reg_type = REG_VALUE_TYPE(0);
    let mut size: u32 = 0;
    let ok = RegQueryValueExW(
        hkey,
        w!("Data"),
        None,
        Some(&mut reg_type),
        None,
        Some(&mut size),
    )
    .is_ok()
        && reg_type == REG_BINARY
        && (25..=512).contains(&size);
    let mut buf = if ok { vec![0u8; size as usize] } else { Vec::new() };
    let read_ok = ok
        && RegQueryValueExW(
            hkey,
            w!("Data"),
            None,
            Some(&mut reg_type),
            Some(buf.as_mut_ptr()),
            Some(&mut size),
        )
        .is_ok();
    let _ = RegCloseKey(hkey);
    if read_ok {
        Some(buf)
    } else {
        None
    }
}

pub fn is_night_light_on() -> bool {
    unsafe { read_night_light_blob() }
        .map(|b| is_night_light_blob_on(&b))
        .unwrap_or(false)
}

pub fn toggle_night_light() -> Result<bool, String> {
    unsafe {
        let cur = read_night_light_blob()
            .ok_or_else(|| "No se pudo leer el estado de Luz nocturna".to_string())?;
        let (next_blob, new_state) = toggle_night_light_blob(&cur)
            .ok_or_else(|| "Formato de Luz nocturna no compatible".to_string())?;
        let mut hkey = HKEY::default();
        if RegOpenKeyExW(
            HKEY_CURRENT_USER,
            NIGHT_LIGHT_REG_PATH,
            0,
            KEY_SET_VALUE,
            &mut hkey,
        )
        .is_err()
        {
            return Err("No se pudo abrir la clave de Luz nocturna".to_string());
        }
        let res = RegSetValueExW(hkey, w!("Data"), 0, REG_BINARY, Some(&next_blob));
        let _ = RegCloseKey(hkey);
        if res.is_ok() {
            Ok(new_state)
        } else {
            Err("No se pudo guardar Luz nocturna".to_string())
        }
    }
}

unsafe fn read_reg_dword_nonzero(root: HKEY, subkey: PCWSTR, value_name: PCWSTR) -> bool {
    let mut hkey = HKEY::default();
    if RegOpenKeyExW(root, subkey, 0, KEY_READ, &mut hkey).is_err() {
        return false;
    }
    let mut reg_type = REG_VALUE_TYPE(0);
    let mut val: u32 = 0;
    let mut size = size_of::<u32>() as u32;
    let ok = RegQueryValueExW(
        hkey,
        value_name,
        None,
        Some(&mut reg_type),
        Some(&mut val as *mut u32 as *mut u8),
        Some(&mut size),
    )
    .is_ok();
    let _ = RegCloseKey(hkey);
    ok && reg_type == REG_DWORD && val != 0
}

/// Returns `(wifi_on, bt_on, airplane_on)` via WinRT `Windows.Devices.Radios` + system RadioManagement key.
pub fn get_radio_states() -> (bool, bool, bool) {
    let wifi_fallback = is_wifi_radio_on();
    let airplane_reg = unsafe {
        read_reg_dword_nonzero(
            HKEY_LOCAL_MACHINE,
            w!("SYSTEM\\CurrentControlSet\\Control\\RadioManagement\\SystemRadioState"),
            w!(""),
        )
    };
    let mut wifi_found = false;
    let mut wifi_on = wifi_fallback;
    let mut bt_found = false;
    let mut bt_on = false;

    unsafe {
        let hr = CoInitializeEx(None, COINIT_MULTITHREADED);
        if let Ok(op) = Radio::GetRadiosAsync() {
            if let Ok(radios) = op.get() {
                for r in radios {
                    if let Ok(kind) = r.Kind() {
                        let is_on = r.State().ok() == Some(RadioState::On);
                        if kind == RadioKind::WiFi {
                            if !wifi_found {
                                wifi_on = false;
                                wifi_found = true;
                            }
                            wifi_on |= is_on;
                        } else if kind == RadioKind::Bluetooth {
                            bt_found = true;
                            bt_on |= is_on;
                        }
                    }
                }
            }
        }
        if hr.is_ok() {
            CoUninitialize();
        }
    }

    let airplane_on = airplane_reg || (!wifi_on && !bt_on && (wifi_found || bt_found));
    (wifi_on, bt_on, airplane_on)
}

/// Enables or disables Bluetooth radios natively via `Windows.Devices.Radios`.
pub fn set_bluetooth_radio(enable: bool) -> Result<(), String> {
    let target = if enable {
        RadioState::On
    } else {
        RadioState::Off
    };
    let mut updated = false;
    unsafe {
        let hr = CoInitializeEx(None, COINIT_MULTITHREADED);
        if let Ok(op) = Radio::GetRadiosAsync() {
            if let Ok(radios) = op.get() {
                for r in radios {
                    if r.Kind().ok() == Some(RadioKind::Bluetooth) {
                        if let Ok(set_op) = r.SetStateAsync(target) {
                            let _ = set_op.get();
                            updated = true;
                        }
                    }
                }
            }
        }
        if hr.is_ok() {
            CoUninitialize();
        }
    }
    if updated {
        Ok(())
    } else {
        Err("No se encontró radio Bluetooth".to_string())
    }
}

/// Toggles all Wi-Fi + Bluetooth radios for Airplane-mode behavior via `Windows.Devices.Radios`.
pub fn set_airplane_radios(enable_airplane: bool) -> Result<(), String> {
    let target = if enable_airplane {
        RadioState::Off
    } else {
        RadioState::On
    };
    let mut updated = false;
    unsafe {
        let hr = CoInitializeEx(None, COINIT_MULTITHREADED);
        if let Ok(op) = Radio::GetRadiosAsync() {
            if let Ok(radios) = op.get() {
                for r in radios {
                    if matches!(r.Kind().ok(), Some(RadioKind::WiFi | RadioKind::Bluetooth)) {
                        if let Ok(set_op) = r.SetStateAsync(target) {
                            let _ = set_op.get();
                            updated = true;
                        }
                    }
                }
            }
        }
        if hr.is_ok() {
            CoUninitialize();
        }
    }
    if updated {
        Ok(())
    } else {
        Err("No se pudieron controlar las radios inalámbricas".to_string())
    }
}

/// Returns active state for the 6 items in `ACCESS_ITEMS`:
/// `[Magnifier, On-Screen Keyboard, Narrator, Live Captions, Color Filters, High Contrast]`.
pub fn accessibility_states() -> [bool; 6] {
    unsafe {
        let mag = FindWindowW(w!("MagUIClass"), PCWSTR::null())
            .map(|h| !h.0.is_null())
            .unwrap_or(false);
        let osk = FindWindowW(w!("OSKMainClass"), PCWSTR::null())
            .map(|h| !h.0.is_null())
            .unwrap_or(false);
        let nar = FindWindowW(w!("NarratorHelperWindow"), PCWSTR::null())
            .map(|h| !h.0.is_null())
            .unwrap_or(false);
        let cap = FindWindowW(w!("LiveCaptionsDesktopWindow"), PCWSTR::null())
            .map(|h| !h.0.is_null())
            .unwrap_or(false);
        let color = read_reg_dword_nonzero(
            HKEY_CURRENT_USER,
            w!("Software\\Microsoft\\ColorFiltering"),
            w!("Active"),
        );
        let hc = crate::system_info::is_high_contrast();
        [mag, osk, nar, cap, color, hc]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_parse_netsh_networks_es_and_en() {
        let sample = r#"
SSID 1 : Carvajal Hernandez
    Tipo de red           : Infraestructura
    Autenticación         : WPA2-Personal
    Cifrado               : CCMP
    BSSID 1               : aa:bb:cc:dd:ee:ff
         Señal            : 86%

SSID 2 : Cafe Gratis
    Authentication        : Open
    BSSID 1               : 11:22:33:44:55:66
         Signal           : 54%
"#;
        let mut saved = HashSet::new();
        saved.insert("Carvajal Hernandez".to_string());
        let nets = parse_netsh_networks(sample, "Carvajal Hernandez", &saved);
        assert_eq!(nets.len(), 2);
        assert_eq!(nets[0].ssid, "Carvajal Hernandez");
        assert!(nets[0].connected);
        assert!(nets[0].secured);
        assert_eq!(nets[0].signal, 86);
        assert_eq!(nets[1].ssid, "Cafe Gratis");
        assert!(!nets[1].connected);
        assert!(!nets[1].secured);
        assert_eq!(nets[1].signal, 54);
    }

    #[test]
    fn test_saved_profiles_exact_case_and_current_user() {
        let raw = "    All User Profile     : Dany\n    Current User Profile : Casa\n";
        let profiles = parse_saved_profiles(raw);
        assert!(profiles.contains("Dany"));
        assert!(!profiles.contains("dany"));
        assert!(profiles.contains("Casa"));

        let sample = "SSID 1 : dany\n    Autenticacin : WPA2-Personal\n    Seal : 80%\n";
        let nets = parse_netsh_networks(sample, "Dany", &profiles);
        let dany_lower = nets.iter().find(|n| n.ssid == "dany").expect("dany");
        assert!(!dany_lower.connected);
        assert!(!dany_lower.saved);
        assert!(dany_lower.secured);
        assert_eq!(dany_lower.signal, 80);
    }

    #[test]
    fn test_xml_escape_and_profile() {
        let xml = build_wifi_profile_xml("Red <Casa> & \"Amigos\"", Some("p@ss<1>&2"));
        assert!(xml.contains("&lt;Casa&gt; &amp; &quot;Amigos&quot;"));
        assert!(xml.contains("p@ss&lt;1&gt;&amp;2"));
    }

    #[test]
    fn test_parse_bt_lines_filters_noise() {
        let raw = "\nOK|Sony WH-1000XM5\nUnknown|Microsoft Bluetooth Enumerator\nOK|Logitech MX Master 3S\n";
        let devs = parse_bt_lines(raw);
        assert_eq!(devs.len(), 2);
        assert_eq!(devs[0].name, "Logitech MX Master 3S");
        assert!(devs[0].connected);
        assert_eq!(devs[1].name, "Sony WH-1000XM5");
    }

    #[test]
    fn test_parse_powercfg_list() {
        let raw = "\nGUID de plan de energía: 381b4222-f694-41f0-9685-ff5bb260df2e  (Equilibrado) *\nGUID de plan de energía: 8c5e7fda-e8bf-4a96-9a85-a6e23a8c635c  (Alto rendimiento)\n";
        let plans = parse_powercfg_list(raw);
        assert_eq!(plans.len(), 2);
        assert!(plans[0].active);
        assert_eq!(plans[0].name, "Equilibrado");
        assert!(!plans[1].active);
        assert_eq!(plans[1].name, "Alto rendimiento");
    }

    #[test]
    fn test_zeroize_string_wipes_capacity() {
        let mut s = String::from("SuperSecretWifi123!");
        let cap = s.capacity();
        let ptr = s.as_ptr();
        zeroize_string(&mut s);
        assert!(s.is_empty());
        let slice = unsafe { std::slice::from_raw_parts(ptr, cap.min(19)) };
        assert!(slice.iter().all(|&b| b == 0));
    }

    #[test]
    fn test_night_light_blob_toggle_roundtrip() {
        let off_sample: Vec<u8> = vec![
            0x43, 0x42, 0x01, 0x00, 0x0A, 0x02, 0x01, 0x00, 0x2A, 0x06, 0xA9, 0xEB, 0x89, 0xD9,
            0x06, 0x2A, 0x2B, 0x0E, 0x13, 0x43, 0x42, 0x01, 0x00, 0xD0, 0x0A, 0x02, 0xC6, 0x14,
            0xC9, 0xCD, 0xAB, 0xDA, 0xFE, 0xA1, 0xD6, 0xEE, 0x01, 0x00, 0x00, 0x00, 0x00,
        ];
        assert!(!is_night_light_blob_on(&off_sample));
        let (on_blob, is_on) = toggle_night_light_blob(&off_sample).expect("toggle on");
        assert!(is_on);
        assert!(is_night_light_blob_on(&on_blob));
        assert_eq!(on_blob.len(), off_sample.len() + 2);
        assert_eq!(&on_blob[23..25], &[0x10, 0x00]);

        let (off_again, is_on2) = toggle_night_light_blob(&on_blob).expect("toggle off");
        assert!(!is_on2);
        assert!(!is_night_light_blob_on(&off_again));
        assert_eq!(off_again.len(), off_sample.len());
    }
}
