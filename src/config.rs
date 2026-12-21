use serde::{Deserialize, Serialize};
use std::fs;
use std::os::windows::ffi::OsStrExt;
use std::path::PathBuf;

use windows::core::{w, PCWSTR};
use windows::Win32::System::Registry::{
    RegCloseKey, RegCreateKeyExW, RegDeleteValueW, RegOpenKeyExW, RegQueryValueExW, RegSetValueExW,
    HKEY, HKEY_CURRENT_USER, KEY_READ, KEY_SET_VALUE, REG_OPTION_NON_VOLATILE, REG_SZ,
    REG_VALUE_TYPE,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum BackdropMaterial {
    Glass,
    Acrylic,
    Mica,
    MicaAlt,
    Solid,
}

impl BackdropMaterial {
    pub fn label(self) -> &'static str {
        match self {
            Self::Glass => "Glass",
            Self::Acrylic => "Acrylic",
            Self::Mica => "Mica",
            Self::MicaAlt => "Mica Alt",
            Self::Solid => "Sólido",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum BlurLevel {
    None,
    Soft,
    Strong,
}

impl BlurLevel {
    pub fn label(self) -> &'static str {
        match self {
            Self::None => "Sin blur",
            Self::Soft => "Suave",
            Self::Strong => "Fuerte",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum AccentPreset {
    Windows,
    FluentBlue,
    Cyan,
    Emerald,
    Lime,
    Amber,
    Coral,
    Rose,
    Violet,
    Monochrome,
}

impl AccentPreset {
    pub fn all() -> [Self; 10] {
        [
            Self::Windows,
            Self::FluentBlue,
            Self::Cyan,
            Self::Emerald,
            Self::Lime,
            Self::Amber,
            Self::Coral,
            Self::Rose,
            Self::Violet,
            Self::Monochrome,
        ]
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Windows => "Windows",
            Self::FluentBlue => "Azul",
            Self::Cyan => "Cian",
            Self::Emerald => "Esmeralda",
            Self::Lime => "Lima",
            Self::Amber => "Ámbar",
            Self::Coral => "Coral",
            Self::Rose => "Rosa",
            Self::Violet => "Violeta",
            Self::Monochrome => "Neutro",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum BarMode {
    Floating,
    Edge,
}

/// Where the independent command palette (TinyStart) appears on screen.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum PalettePosition {
    Centered,
    TopCenter,
    BottomCenter,
}

impl PalettePosition {
    pub fn all() -> [Self; 3] {
        [Self::Centered, Self::TopCenter, Self::BottomCenter]
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Centered => "Centrada",
            Self::TopCenter => "Arriba",
            Self::BottomCenter => "Abajo",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct PaletteSectionsConfig {
    pub pinned: bool,
    pub recent: bool,
    pub apps: bool,
    pub ai: bool,
    pub commands: bool,
    pub more_apps: bool,
}

impl Default for PaletteSectionsConfig {
    fn default() -> Self {
        Self {
            pinned: true,
            recent: true,
            apps: true,
            ai: true,
            commands: true,
            more_apps: true,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct ModulesConfig {
    pub start: bool,
    pub apps: bool,
    pub system_tray: bool,
    pub volume: bool,
    pub network: bool,
    pub battery: bool,
    pub clock: bool,
    pub show_desktop: bool,
}

impl Default for ModulesConfig {
    fn default() -> Self {
        Self {
            start: true,
            apps: true,
            system_tray: true,
            volume: true,
            network: true,
            battery: true,
            clock: true,
            show_desktop: true,
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct PinnedApp {
    pub name: String,
    pub exe_path: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    pub material: BackdropMaterial,
    /// Blur intensity for Glass mode (`none` = pure crystal, `soft` = transient blur, `strong` = acrylic blur)
    pub blur_level: BlurLevel,
    pub accent: AccentPreset,
    /// Glass tint opacity 0..=100 for the taskbar & popups
    pub glass_opacity: u8,
    /// Independent opacity 0..=100 for the Settings window
    pub settings_opacity: u8,
    /// Default placement of the command palette (dragging it overrides per session)
    pub palette_position: PalettePosition,
    pub mode: BarMode,
    /// Height in logical pixels (4px grid: 36 / 40 / 44)
    pub height: i32,
    /// Bottom margin in logical pixels when in Floating mode
    pub floating_margin: i32,
    /// Corner radius in logical pixels (rounded corners)
    pub corner_radius: f32,
    /// Keep bar short (auto-fit width to content) in Floating or Edge mode
    pub compact_width: bool,
    /// Auto-hide bar so windows can use 100% full screen height behind it
    pub auto_hide: bool,
    /// Hide native Windows taskbar while TinyBar is running
    pub replace_native_taskbar: bool,
    /// Show 24h clock format
    pub clock_24h: bool,
    /// Preview the desktop on hover over the Show Desktop strip (Aero Peek / Vistazo)
    pub desktop_peek: bool,
    /// Intercept Alt+Space to open TinyStart (in addition to solo Win tap)
    pub hijack_alt_space: bool,
    pub modules: ModulesConfig,
    /// Visible sections on the Command Palette home screen
    pub palette_sections: PaletteSectionsConfig,
    pub pinned: Vec<PinnedApp>,
    /// Custom order of system tray icons (lowercase exe paths)
    pub tray_order: Vec<String>,
    /// System tray apps pinned visibly on the main taskbar (lowercase exe paths)
    pub pinned_tray: Vec<String>,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            material: BackdropMaterial::Acrylic,
            blur_level: BlurLevel::None,
            accent: AccentPreset::Windows,
            glass_opacity: 25,
            settings_opacity: 72,
            palette_position: PalettePosition::Centered,
            mode: BarMode::Floating,
            height: 40,
            floating_margin: 8,
            corner_radius: 12.0,
            compact_width: true,
            auto_hide: false,
            replace_native_taskbar: true,
            clock_24h: true,
            desktop_peek: true,
            hijack_alt_space: true,
            modules: ModulesConfig::default(),
            palette_sections: PaletteSectionsConfig::default(),
            pinned: Vec::new(),
            tray_order: Vec::new(),
            pinned_tray: Vec::new(),
        }
    }
}

impl Config {
    pub fn config_path() -> PathBuf {
        if let Ok(appdata) = std::env::var("APPDATA") {
            let dir = PathBuf::from(appdata).join("tinybar");
            let _ = fs::create_dir_all(&dir);
            return dir.join("config.toml");
        }
        PathBuf::from("tinybar.toml")
    }

    pub fn sanitize(&mut self) {
        self.glass_opacity = self.glass_opacity.min(100);
        self.settings_opacity = self.settings_opacity.clamp(20, 100);
        self.height = self.height.clamp(30, 64);
        self.floating_margin = self.floating_margin.clamp(0, 48);
        self.corner_radius = if self.corner_radius.is_finite() {
            self.corner_radius.clamp(0.0, 24.0)
        } else {
            12.0
        };
    }

    pub fn load() -> Self {
        const MAX_CONFIG_BYTES: u64 = 1024 * 1024;
        let path = Self::config_path();
        if path.exists() {
            let within_limit = fs::metadata(&path)
                .map(|m| m.len() <= MAX_CONFIG_BYTES)
                .unwrap_or(false);
            if within_limit {
                if let Ok(content) = fs::read_to_string(&path) {
                    if let Ok(mut cfg) = toml::from_str::<Config>(&content) {
                        cfg.sanitize();
                        return cfg;
                    }
                }
            }
            // Rotate previous backup (.toml.bak -> .toml.bak2) before overwriting
            let bak = path.with_extension("toml.bak");
            let bak2 = path.with_extension("toml.bak2");
            if bak.exists() {
                let _ = fs::rename(&bak, &bak2);
            }
            let _ = fs::copy(&path, &bak);
            return Self::default();
        }
        let cfg = Self::default();
        let _ = cfg.save();
        cfg
    }

    pub fn save(&self) -> Result<(), String> {
        let path = Self::config_path();
        let text = toml::to_string_pretty(self).map_err(|e| e.to_string())?;
        let tmp = path.with_extension("toml.tmp");
        fs::write(&tmp, &text).map_err(|e| e.to_string())?;
        if fs::rename(&tmp, &path).is_err() {
            fs::write(&path, &text).map_err(|e| e.to_string())?;
            let _ = fs::remove_file(&tmp);
        }
        Ok(())
    }
}

/// Checks if TinyBar is registered to start with Windows (`HKCU\...\Run\TinyBar`).
pub fn is_startup_enabled() -> bool {
    unsafe {
        let mut hkey = HKEY::default();
        if RegOpenKeyExW(
            HKEY_CURRENT_USER,
            w!("Software\\Microsoft\\Windows\\CurrentVersion\\Run"),
            0,
            KEY_READ,
            &mut hkey,
        )
        .is_ok()
        {
            let mut size = 0u32;
            let exists = RegQueryValueExW(hkey, w!("TinyBar"), None, None, None, Some(&mut size))
                .is_ok();
            let _ = RegCloseKey(hkey);
            return exists;
        }
    }
    false
}

/// Enables or disables starting TinyBar automatically when signing in to Windows.
pub fn set_startup_enabled(enable: bool) {
    unsafe {
        let mut hkey = HKEY::default();
        if RegOpenKeyExW(
            HKEY_CURRENT_USER,
            w!("Software\\Microsoft\\Windows\\CurrentVersion\\Run"),
            0,
            KEY_SET_VALUE,
            &mut hkey,
        )
        .is_err()
        {
            return;
        }
        if enable {
            if let Ok(exe) = std::env::current_exe() {
                let quoted = format!("\"{}\"", exe.to_string_lossy());
                let wide: Vec<u16> = std::ffi::OsStr::new(&quoted)
                    .encode_wide()
                    .chain(std::iter::once(0))
                    .collect();
                let bytes = std::slice::from_raw_parts(
                    wide.as_ptr() as *const u8,
                    wide.len() * std::mem::size_of::<u16>(),
                );
                let _ = RegSetValueExW(hkey, w!("TinyBar"), 0, REG_SZ, Some(bytes));
            }
        } else {
            let _ = RegDeleteValueW(hkey, w!("TinyBar"));
        }
        let _ = RegCloseKey(hkey);
    }
}

const WINLOGON_SUBKEY: PCWSTR = w!("Software\\Microsoft\\Windows NT\\CurrentVersion\\Winlogon");

fn format_shell_exe_value(exe_path: &str) -> String {
    if exe_path.contains(' ') {
        format!("\"{exe_path}\"")
    } else {
        exe_path.to_string()
    }
}

/// Returns true if per-user Windows Shell (`HKCU\...\Winlogon\Shell`) points to `tinybar.exe`.
pub fn is_shell_replacement_enabled() -> bool {
    unsafe {
        let mut hkey = HKEY::default();
        if RegOpenKeyExW(HKEY_CURRENT_USER, WINLOGON_SUBKEY, 0, KEY_READ, &mut hkey).is_ok() {
            let mut reg_type = REG_VALUE_TYPE(0);
            let mut buf = [0u16; 512];
            let mut size_bytes = (buf.len() * std::mem::size_of::<u16>()) as u32;
            let ok = RegQueryValueExW(
                hkey,
                w!("Shell"),
                None,
                Some(&mut reg_type),
                Some(buf.as_mut_ptr() as *mut u8),
                Some(&mut size_bytes),
            )
            .is_ok();
            let _ = RegCloseKey(hkey);
            if ok && reg_type == REG_SZ {
                let u16_len = (size_bytes as usize / 2).min(buf.len());
                let val = String::from_utf16_lossy(&buf[..u16_len])
                    .trim_end_matches('\0')
                    .to_ascii_lowercase();
                return val.contains("tinybar.exe");
            }
        }
    }
    false
}

/// Sets or removes per-user `HKCU\Software\Microsoft\Windows NT\CurrentVersion\Winlogon\Shell`.
/// When enabled, Windows launches TinyBar at logon instead of `explorer.exe`.
/// When disabled, removes the override so Windows falls back to `HKLM\...\Winlogon\Shell`.
pub fn set_shell_replacement_enabled(enable: bool) {
    unsafe {
        let mut hkey = HKEY::default();
        if RegCreateKeyExW(
            HKEY_CURRENT_USER,
            WINLOGON_SUBKEY,
            0,
            None,
            REG_OPTION_NON_VOLATILE,
            KEY_SET_VALUE,
            None,
            &mut hkey,
            None,
        )
        .is_err()
        {
            return;
        }
        if enable {
            if let Ok(exe) = std::env::current_exe() {
                let value = format_shell_exe_value(&exe.to_string_lossy());
                let wide: Vec<u16> = std::ffi::OsStr::new(&value)
                    .encode_wide()
                    .chain(std::iter::once(0))
                    .collect();
                let bytes = std::slice::from_raw_parts(
                    wide.as_ptr() as *const u8,
                    wide.len() * std::mem::size_of::<u16>(),
                );
                let _ = RegSetValueExW(hkey, w!("Shell"), 0, REG_SZ, Some(bytes));
            }
        } else {
            let _ = RegDeleteValueW(hkey, w!("Shell"));
        }
        let _ = RegCloseKey(hkey);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_format_shell_exe_value() {
        assert_eq!(
            format_shell_exe_value(r"C:\Users\Dany\.cargo\bin\tinybar.exe"),
            r"C:\Users\Dany\.cargo\bin\tinybar.exe"
        );
        assert_eq!(
            format_shell_exe_value(r"C:\Program Files\TinyBar\tinybar.exe"),
            r#""C:\Program Files\TinyBar\tinybar.exe""#
        );
    }

    #[test]
    fn test_config_toml_roundtrip() {
        let cfg = Config {
            material: BackdropMaterial::MicaAlt,
            accent: AccentPreset::Emerald,
            glass_opacity: 40,
            palette_position: PalettePosition::TopCenter,
            height: 36,
            compact_width: true,
            auto_hide: true,
            desktop_peek: false,
            tray_order: vec![
                "c:\\apps\\first.exe".to_string(),
                "c:\\apps\\second.exe".to_string(),
            ],
            ..Default::default()
        };

        let serialized = toml::to_string_pretty(&cfg).expect("serialize");
        let parsed: Config = toml::from_str(&serialized).expect("deserialize");

        assert_eq!(parsed.material, BackdropMaterial::MicaAlt);
        assert_eq!(parsed.accent, AccentPreset::Emerald);
        assert_eq!(parsed.glass_opacity, 40);
        assert_eq!(parsed.palette_position, PalettePosition::TopCenter);
        assert_eq!(parsed.height, 36);
        assert!(parsed.compact_width);
        assert!(parsed.auto_hide);
        assert!(!parsed.desktop_peek);
        assert_eq!(parsed.tray_order, cfg.tray_order);
    }

    #[test]
    fn test_partial_toml_uses_defaults() {
        let parsed: Config = toml::from_str("glass_opacity = 10\n").expect("partial toml");
        assert_eq!(parsed.glass_opacity, 10);
        assert_eq!(parsed.material, BackdropMaterial::Acrylic);
        assert_eq!(parsed.accent, AccentPreset::Windows);
        assert_eq!(parsed.palette_position, PalettePosition::Centered);
        assert!(parsed.desktop_peek);
        assert!(parsed.modules.show_desktop);
        assert!(parsed.palette_sections.recent);
        assert!(parsed.palette_sections.ai);
    }
}
