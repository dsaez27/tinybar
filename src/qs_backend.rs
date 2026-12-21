use std::collections::HashSet;
use std::ffi::c_void;
use std::fs;
use std::os::windows::process::CommandExt;
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use windows::core::{s, w, GUID};
use windows::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};

const CREATE_NO_WINDOW: u32 = 0x0800_0000;
static TEMP_PROFILE_SEQ: AtomicU64 = AtomicU64::new(1);

#[repr(C)]
struct WlanInterfaceInfo {
    interface_guid: GUID,
    description: [u16; 256],
    is_state: u32,
}

#[repr(C)]
struct WlanInterfaceInfoList {
    num_items: u32,
    index: u32,
    items: [WlanInterfaceInfo; 1],
}

/// Triggers an active hardware Wi-Fi scan via `wlanapi.dll!WlanScan` (loaded dynamically so
/// zero extra Cargo features are needed). On Windows 11, `netsh wlan show networks` only reads
/// the passive cache until `WlanScan` wakes the radio to discover nearby networks.
pub fn trigger_wlan_scan() -> bool {
    type WlanOpenHandleFn =
        unsafe extern "system" fn(u32, *const c_void, *mut u32, *mut *mut c_void) -> u32;
    type WlanCloseHandleFn = unsafe extern "system" fn(*mut c_void, *const c_void) -> u32;
    type WlanEnumInterfacesFn =
        unsafe extern "system" fn(*mut c_void, *const c_void, *mut *mut WlanInterfaceInfoList) -> u32;
    type WlanScanFn = unsafe extern "system" fn(
        *mut c_void,
        *const GUID,
        *const c_void,
        *const c_void,
        *const c_void,
    ) -> u32;
    type WlanFreeMemoryFn = unsafe extern "system" fn(*mut c_void);

    unsafe {
        let Ok(lib) = LoadLibraryW(w!("wlanapi.dll")) else {
            return false;
        };
        let (Some(p_open), Some(p_close), Some(p_enum), Some(p_scan), Some(p_free)) = (
            GetProcAddress(lib, s!("WlanOpenHandle")),
            GetProcAddress(lib, s!("WlanCloseHandle")),
            GetProcAddress(lib, s!("WlanEnumInterfaces")),
            GetProcAddress(lib, s!("WlanScan")),
            GetProcAddress(lib, s!("WlanFreeMemory")),
        ) else {
            return false;
        };
        let wlan_open: WlanOpenHandleFn = std::mem::transmute(p_open);
        let wlan_close: WlanCloseHandleFn = std::mem::transmute(p_close);
        let wlan_enum: WlanEnumInterfacesFn = std::mem::transmute(p_enum);
        let wlan_scan: WlanScanFn = std::mem::transmute(p_scan);
        let wlan_free: WlanFreeMemoryFn = std::mem::transmute(p_free);

        let mut negotiated: u32 = 0;
        let mut handle: *mut c_void = std::ptr::null_mut();
        if wlan_open(2, std::ptr::null(), &mut negotiated, &mut handle) != 0 || handle.is_null() {
            return false;
        }
        let mut list_ptr: *mut WlanInterfaceInfoList = std::ptr::null_mut();
        let mut triggered = false;
        if wlan_enum(handle, std::ptr::null(), &mut list_ptr) == 0 && !list_ptr.is_null() {
            let count = (*list_ptr).num_items as usize;
            let base = &(*list_ptr).items[0] as *const WlanInterfaceInfo;
            for i in 0..count {
                let info = &*base.add(i);
                if wlan_scan(
                    handle,
                    &info.interface_guid,
                    std::ptr::null(),
                    std::ptr::null(),
                    std::ptr::null(),
                ) == 0
                {
                    triggered = true;
                }
            }
            wlan_free(list_ptr as *mut c_void);
        }
        let _ = wlan_close(handle, std::ptr::null());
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

fn run_hidden(program: &str, args: &[&str]) -> Option<String> {
    let out = Command::new(program)
        .args(args)
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .ok()?;
    Some(String::from_utf8_lossy(&out.stdout).into_owned())
}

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

/// Reads the current Windows Wi-Fi cache in parallel across the 3 `netsh` queries (~100ms total).
pub fn scan_wifi_networks_cached() -> Vec<WifiNetwork> {
    let (interfaces, profiles_out, networks_out) = std::thread::scope(|s| {
        let t_if = s.spawn(|| run_hidden("netsh", &["wlan", "show", "interfaces"]).unwrap_or_default());
        let t_pr = s.spawn(|| run_hidden("netsh", &["wlan", "show", "profiles"]).unwrap_or_default());
        let t_nw = s.spawn(|| {
            run_hidden("netsh", &["wlan", "show", "networks", "mode=bssid"]).unwrap_or_default()
        });
        (
            t_if.join().unwrap_or_default(),
            t_pr.join().unwrap_or_default(),
            t_nw.join().unwrap_or_default(),
        )
    });
    let connected_ssid = parse_connected_ssid(&interfaces);
    let saved = parse_saved_profiles(&profiles_out);
    parse_netsh_networks(&networks_out, &connected_ssid, &saved)
}

#[allow(dead_code)]
pub fn scan_wifi_networks() -> Vec<WifiNetwork> {
    if trigger_wlan_scan() {
        // Give the Wi-Fi radio a moment to collect probe responses before reading netsh cache.
        std::thread::sleep(Duration::from_millis(1400));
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

pub fn connect_wifi(ssid: &str, password: Option<&str>, create_open_profile: bool) -> Result<String, String> {
    if password.is_some() || create_open_profile {
        let xml = build_wifi_profile_xml(ssid, password);
        let seq = TEMP_PROFILE_SEQ.fetch_add(1, Ordering::Relaxed);
        let pid = std::process::id();
        let tmp = std::env::temp_dir().join(format!("tinybar_wlan_{pid}_{seq}.xml"));
        fs::write(&tmp, xml.as_bytes()).map_err(|e| format!("No se pudo crear perfil: {e}"))?;
        let path_str = tmp.to_string_lossy().into_owned();
        let add_out = Command::new("netsh")
            .args(["wlan", "add", "profile", &format!("filename={path_str}"), "user=current"])
            .creation_flags(CREATE_NO_WINDOW)
            .output();
        let _ = fs::remove_file(&tmp);
        match add_out {
            Ok(o) if o.status.success() => {}
            Ok(o) => {
                let msg = String::from_utf8_lossy(&o.stdout).trim().to_string();
                return Err(if msg.is_empty() {
                    "Error agregando perfil Wi-Fi".to_string()
                } else {
                    msg
                });
            }
            Err(e) => return Err(format!("No se pudo ejecutar netsh: {e}")),
        }
    }

    let out = Command::new("netsh")
        .args([
            "wlan",
            "connect",
            &format!("name={ssid}"),
            &format!("ssid={ssid}"),
        ])
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .map_err(|e| format!("No se pudo conectar: {e}"))?;
    if !out.status.success() {
        let msg = String::from_utf8_lossy(&out.stdout).trim().to_string();
        return Err(if msg.is_empty() {
            "No se pudo conectar a la red".to_string()
        } else {
            msg
        });
    }

    // Verify Windows actually connected to this SSID rather than trusting exit code 0.
    for _ in 0..7 {
        std::thread::sleep(Duration::from_millis(500));
        if let Some(iface) = run_hidden("netsh", &["wlan", "show", "interfaces"]) {
            if parse_connected_ssid(&iface) == ssid {
                return Ok(format!("Conectado a {ssid}"));
            }
        }
    }
    Err("Clave incorrecta o red fuera de alcance".to_string())
}

pub fn forget_wifi(ssid: &str) -> Result<(), String> {
    let out = Command::new("netsh")
        .args(["wlan", "delete", "profile", &format!("name={ssid}")])
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .map_err(|e| format!("Error al olvidar red: {e}"))?;
    if out.status.success() {
        Ok(())
    } else {
        Err("No se pudo olvidar el perfil".to_string())
    }
}

pub fn disconnect_wifi() -> Result<(), String> {
    let out = Command::new("netsh")
        .args(["wlan", "disconnect"])
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .map_err(|e| format!("Error al desconectar: {e}"))?;
    if out.status.success() {
        Ok(())
    } else {
        Err("No se pudo desconectar".to_string())
    }
}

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
    let script = "Get-PnpDevice -Class Bluetooth -ErrorAction SilentlyContinue | ForEach-Object { if ($_.FriendlyName) { Write-Output ($_.Status + '|' + $_.FriendlyName) } }";
    let out = run_hidden(
        "powershell.exe",
        &["-NoProfile", "-NonInteractive", "-WindowStyle", "Hidden", "-Command", script],
    )
    .unwrap_or_default();
    parse_bt_lines(&out)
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
    let out = run_hidden("powercfg", &["/list"]).unwrap_or_default();
    parse_powercfg_list(&out)
}

pub fn set_power_plan(guid: &str) -> bool {
    Command::new("powercfg")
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
}
