use std::collections::{HashMap, HashSet};
use std::ffi::c_void;
use std::mem::size_of;
use std::os::windows::process::CommandExt;
use std::process::Command;
use std::sync::atomic::{compiler_fence, Ordering};

use windows::core::{GUID, PCWSTR};
use windows::Win32::Devices::Bluetooth::{
    BluetoothFindDeviceClose, BluetoothFindFirstDevice, BluetoothFindNextDevice,
    BLUETOOTH_DEVICE_INFO, BLUETOOTH_DEVICE_SEARCH_PARAMS,
};
use windows::Win32::Foundation::{BOOL, HANDLE};
use windows::Win32::NetworkManagement::WiFi::{
    dot11_BSS_type_any, wlan_connection_mode_profile, wlan_interface_state_connected,
    wlan_intf_opcode_current_connection, WlanCloseHandle, WlanConnect, WlanDeleteProfile,
    WlanDisconnect, WlanEnumInterfaces, WlanFreeMemory, WlanGetAvailableNetworkList,
    WlanGetProfileList, WlanOpenHandle, WlanQueryInterface, WlanReasonCodeToString, WlanScan,
    WlanSetProfile, WLAN_AVAILABLE_NETWORK_CONNECTED, WLAN_AVAILABLE_NETWORK_HAS_PROFILE,
    WLAN_AVAILABLE_NETWORK_LIST, WLAN_CONNECTION_ATTRIBUTES, WLAN_CONNECTION_PARAMETERS,
    WLAN_INTERFACE_INFO_LIST, WLAN_PROFILE_INFO_LIST, WLAN_PROFILE_USER,
};

const CREATE_NO_WINDOW: u32 = 0x0800_0000;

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
    pub connected: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PowerPlan {
    pub guid: String,
    pub name: String,
    pub active: bool,
}

#[allow(dead_code)]
fn run_hidden(program: &str, args: &[&str]) -> Option<String> {
    let out = Command::new(program)
        .args(args)
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .ok()?;
    Some(String::from_utf8_lossy(&out.stdout).into_owned())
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
                connected: status.eq_ignore_ascii_case("ok"),
            });
        }
    }
    out.sort_by(|a, b| {
        b.connected
            .cmp(&a.connected)
            .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
    });
    out
}

pub fn scan_bt_devices() -> Vec<BtDevice> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    let params = BLUETOOTH_DEVICE_SEARCH_PARAMS {
        dwSize: size_of::<BLUETOOTH_DEVICE_SEARCH_PARAMS>() as u32,
        fReturnAuthenticated: BOOL(1),
        fReturnRemembered: BOOL(1),
        fReturnUnknown: BOOL(0),
        fReturnConnected: BOOL(1),
        fIssueInquiry: BOOL(0),
        cTimeoutMultiplier: 0,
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
                if !name.is_empty() && seen.insert(name.to_lowercase()) {
                    out.push(BtDevice {
                        name,
                        connected: info.fConnected.as_bool(),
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
            .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
    });
    out
}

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

pub fn list_power_plans() -> Vec<PowerPlan> {
    let exe = crate::system_info::system32_exe("powercfg.exe");
    let out = Command::new(exe)
        .args(["/list"])
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .ok()
        .map(|o| String::from_utf8_lossy(&o.stdout).into_owned())
        .unwrap_or_default();
    parse_powercfg_list(&out)
}

pub fn set_power_plan(guid: &str) -> bool {
    let exe = crate::system_info::system32_exe("powercfg.exe");
    Command::new(exe)
        .args(["/setactive", guid])
        .creation_flags(CREATE_NO_WINDOW)
        .status()
        .map(|s| s.success())
        .unwrap_or(false)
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
}
