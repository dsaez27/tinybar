use std::ffi::c_void;
use std::mem::size_of;

use windows::core::w;
use windows::Win32::Foundation::HWND;
use windows::Win32::Graphics::Dwm::{
    DwmExtendFrameIntoClientArea, DwmSetWindowAttribute, DWMSBT_MAINWINDOW, DWMSBT_NONE,
    DWMSBT_TABBEDWINDOW, DWMSBT_TRANSIENTWINDOW, DWMWA_BORDER_COLOR, DWMWA_SYSTEMBACKDROP_TYPE,
    DWMWA_USE_IMMERSIVE_DARK_MODE, DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_DONOTROUND, DWMWCP_ROUND,
    DWMWCP_ROUNDSMALL, DWMWA_COLOR_NONE, DWM_SYSTEMBACKDROP_TYPE, DWM_WINDOW_CORNER_PREFERENCE,
};
use windows::Win32::System::Registry::{
    RegCloseKey, RegOpenKeyExW, RegQueryValueExW, HKEY, HKEY_CURRENT_USER, KEY_READ, REG_DWORD,
    REG_VALUE_TYPE,
};
use windows::Win32::UI::Controls::MARGINS;

use crate::config::{BackdropMaterial, BarMode};

/// Reads Windows 11 system dark mode preference from Registry.
pub fn is_dark_mode() -> bool {
    unsafe {
        let mut hkey = HKEY::default();
        let subkey = w!("Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize");
        if RegOpenKeyExW(HKEY_CURRENT_USER, subkey, 0, KEY_READ, &mut hkey).is_ok() {
            let mut value: u32 = 0;
            let mut size = size_of::<u32>() as u32;
            let mut reg_type = REG_VALUE_TYPE::default();
            let res = RegQueryValueExW(
                hkey,
                w!("SystemUsesLightTheme"),
                None,
                Some(&mut reg_type),
                Some(&mut value as *mut u32 as *mut u8),
                Some(&mut size),
            );
            let _ = RegCloseKey(hkey);
            if res.is_ok() && reg_type == REG_DWORD && size == size_of::<u32>() as u32 {
                return value == 0;
            }
        }
    }
    true
}

/// Applies DWM backdrop material (Acrylic, Mica, Mica Alt, or Solid),
/// rounded corners, and dark/light mode to the taskbar HWND.
pub fn apply_backdrop(hwnd: HWND, material: BackdropMaterial, mode: BarMode, dark: bool) {
    unsafe {
        // Extend DWM glass frame across the entire client area so Acrylic/Mica/MicaAlt
        // render cleanly behind our Direct2D premultiplied-alpha surface.
        let margins = MARGINS {
            cxLeftWidth: -1,
            cxRightWidth: -1,
            cyTopHeight: -1,
            cyBottomHeight: -1,
        };
        let _ = DwmExtendFrameIntoClientArea(hwnd, &margins);

        // Dark / Light immersive mode (controls Mica/Acrylic tint)
        let dark_val: u32 = if dark { 1 } else { 0 };
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_USE_IMMERSIVE_DARK_MODE,
            &dark_val as *const u32 as *const c_void,
            size_of::<u32>() as u32,
        );

        // Rounded corners via hardware DWM clipping (clean AA on Acrylic/Mica)
        let corner_pref: DWM_WINDOW_CORNER_PREFERENCE = match mode {
            BarMode::Floating => DWMWCP_ROUND,
            BarMode::Edge => DWMWCP_ROUNDSMALL,
        };
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_WINDOW_CORNER_PREFERENCE,
            &corner_pref as *const DWM_WINDOW_CORNER_PREFERENCE as *const c_void,
            size_of::<DWM_WINDOW_CORNER_PREFERENCE>() as u32,
        );

        // Always disable opaque DWM outer border so our crisp 1px Direct2D specular rim
        // defines the glass edge cleanly (Fluent 2 / Liquid Glass style, no muddy grey frame).
        let border_color: u32 = DWMWA_COLOR_NONE;
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_BORDER_COLOR,
            &border_color as *const u32 as *const c_void,
            size_of::<u32>() as u32,
        );

        // Native Windows 11 backdrop material
        let backdrop_type: DWM_SYSTEMBACKDROP_TYPE = match material {
            BackdropMaterial::Acrylic => DWMSBT_TRANSIENTWINDOW,
            BackdropMaterial::Mica => DWMSBT_MAINWINDOW,
            BackdropMaterial::MicaAlt => DWMSBT_TABBEDWINDOW,
            BackdropMaterial::Solid => DWMSBT_NONE,
        };
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_SYSTEMBACKDROP_TYPE,
            &backdrop_type as *const DWM_SYSTEMBACKDROP_TYPE as *const c_void,
            size_of::<DWM_SYSTEMBACKDROP_TYPE>() as u32,
        );
    }
}

#[allow(dead_code)]
pub fn disable_rounding(hwnd: HWND) {
    unsafe {
        let pref = DWMWCP_DONOTROUND;
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_WINDOW_CORNER_PREFERENCE,
            &pref as *const DWM_WINDOW_CORNER_PREFERENCE as *const c_void,
            size_of::<DWM_WINDOW_CORNER_PREFERENCE>() as u32,
        );
    }
}
