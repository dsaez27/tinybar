use std::ffi::c_void;
use std::mem::size_of;
use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::OnceLock;

use windows::core::{s, w};
use windows::Win32::Foundation::HWND;
use windows::Win32::Graphics::Dwm::{
    DwmExtendFrameIntoClientArea, DwmSetWindowAttribute, DWMSBT_MAINWINDOW, DWMSBT_NONE,
    DWMSBT_TABBEDWINDOW, DWMSBT_TRANSIENTWINDOW, DWMWA_BORDER_COLOR, DWMWA_COLOR_NONE,
    DWMWA_SYSTEMBACKDROP_TYPE, DWMWA_USE_IMMERSIVE_DARK_MODE, DWMWA_WINDOW_CORNER_PREFERENCE,
    DWMWCP_DONOTROUND, DWMWCP_ROUND, DWM_SYSTEMBACKDROP_TYPE,
    DWM_WINDOW_CORNER_PREFERENCE,
};
use windows::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress};
use windows::Win32::System::Registry::{
    RegCloseKey, RegOpenKeyExW, RegQueryValueExW, HKEY, HKEY_CURRENT_USER, KEY_READ, REG_DWORD,
    REG_VALUE_TYPE,
};
use windows::Win32::UI::Controls::MARGINS;

use crate::config::{BackdropMaterial, BarMode, BlurLevel};

static GLOBAL_BLUR_LEVEL: AtomicU8 = AtomicU8::new(0);

pub fn set_blur_level(level: BlurLevel) {
    let v = match level {
        BlurLevel::None => 0,
        BlurLevel::Soft => 1,
        BlurLevel::Strong => 2,
    };
    GLOBAL_BLUR_LEVEL.store(v, Ordering::Relaxed);
}

pub fn current_blur_level() -> BlurLevel {
    match GLOBAL_BLUR_LEVEL.load(Ordering::Relaxed) {
        1 => BlurLevel::Soft,
        2 => BlurLevel::Strong,
        _ => BlurLevel::None,
    }
}

pub fn should_clear_transparent(material: BackdropMaterial) -> bool {
    matches!(
        material,
        BackdropMaterial::Acrylic | BackdropMaterial::Mica | BackdropMaterial::MicaAlt
    ) || (material == BackdropMaterial::Glass && current_blur_level() != BlurLevel::None)
}

/// Effective backdrop material & opacity for floating popups (context menu, tray,
/// calendar, start menu, tooltips) so they stay crisp and legible even when the
/// taskbar itself is set to 0% pure crystal Glass without blur.
pub fn popup_backdrop_params(
    material: BackdropMaterial,
    glass_opacity: u8,
) -> (BackdropMaterial, u8) {
    match material {
        BackdropMaterial::Glass => match current_blur_level() {
            BlurLevel::None if glass_opacity < 28 => {
                (BackdropMaterial::Acrylic, glass_opacity.max(58))
            }
            BlurLevel::None => (BackdropMaterial::Glass, glass_opacity),
            BlurLevel::Soft => (BackdropMaterial::Glass, glass_opacity.max(24)),
            BlurLevel::Strong => (BackdropMaterial::Acrylic, glass_opacity.max(42)),
        },
        BackdropMaterial::Acrylic => (BackdropMaterial::Acrylic, glass_opacity.max(38)),
        other => (other, glass_opacity),
    }
}

pub fn apply_popup_backdrop(
    hwnd: HWND,
    material: BackdropMaterial,
    mode: BarMode,
    dark: bool,
    glass_opacity: u8,
) {
    let (eff_mat, eff_op) = popup_backdrop_params(material, glass_opacity);
    apply_backdrop(hwnd, eff_mat, mode, dark, eff_op);
}

#[repr(C)]
struct AccentPolicy {
    accent_state: u32,
    accent_flags: u32,
    gradient_color: u32,
    animation_id: u32,
}

#[repr(C)]
struct WindowCompositionAttribData {
    attrib: u32,
    pv_data: *mut c_void,
    cb_data: usize,
}

const WCA_ACCENT_POLICY: u32 = 19;
const ACCENT_DISABLED: u32 = 0;
const ACCENT_ENABLE_ACRYLICBLURBEHIND: u32 = 4;

type SetWindowCompositionAttributeFn =
    unsafe extern "system" fn(HWND, *mut WindowCompositionAttribData) -> i32;

static SET_WCA_FN: OnceLock<Option<SetWindowCompositionAttributeFn>> = OnceLock::new();

unsafe fn set_accent_policy(hwnd: HWND, state: u32, gradient_abgr: u32) {
    let func_opt = *SET_WCA_FN.get_or_init(|| {
        let user32 = GetModuleHandleW(w!("user32.dll")).ok()?;
        let proc = GetProcAddress(user32, s!("SetWindowCompositionAttribute"))?;
        Some(std::mem::transmute::<
            unsafe extern "system" fn() -> isize,
            SetWindowCompositionAttributeFn,
        >(proc))
    });
    let Some(func) = func_opt else {
        return;
    };
    let mut policy = AccentPolicy {
        accent_state: state,
        accent_flags: 2, // draw all borders / full client blur
        gradient_color: gradient_abgr,
        animation_id: 0,
    };
    let mut data = WindowCompositionAttribData {
        attrib: WCA_ACCENT_POLICY,
        pv_data: &mut policy as *mut AccentPolicy as *mut c_void,
        cb_data: size_of::<AccentPolicy>(),
    };
    let _ = func(hwnd, &mut data);
}

/// Reads Windows 11 system dark mode preference from Registry (strictly validates REG_DWORD).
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

/// Applies true adjustable DWM translucency:
/// - **Acrylic:** uses `SetWindowCompositionAttribute(ACCENT_ENABLE_ACRYLICBLURBEHIND)` so
///   `glass_opacity` (0..=90%) gives genuine crystal-clear frosted glass even when unfocused!
/// - **Mica / Mica Alt / Solid:** uses Windows 11 `DWMWA_SYSTEMBACKDROP_TYPE`.
pub fn apply_backdrop(
    hwnd: HWND,
    material: BackdropMaterial,
    mode: BarMode,
    dark: bool,
    glass_opacity: u8,
) {
    unsafe {
        let margins = MARGINS {
            cxLeftWidth: -1,
            cxRightWidth: -1,
            cyTopHeight: -1,
            cyBottomHeight: -1,
        };
        let _ = DwmExtendFrameIntoClientArea(hwnd, &margins);

        let dark_val: u32 = if dark { 1 } else { 0 };
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_USE_IMMERSIVE_DARK_MODE,
            &dark_val as *const u32 as *const c_void,
            size_of::<u32>() as u32,
        );

        let corner_pref: DWM_WINDOW_CORNER_PREFERENCE = match mode {
            BarMode::Floating => DWMWCP_ROUND,
            BarMode::Edge => DWMWCP_DONOTROUND,
        };
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_WINDOW_CORNER_PREFERENCE,
            &corner_pref as *const DWM_WINDOW_CORNER_PREFERENCE as *const c_void,
            size_of::<DWM_WINDOW_CORNER_PREFERENCE>() as u32,
        );

        let border_color: u32 = DWMWA_COLOR_NONE;
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_BORDER_COLOR,
            &border_color as *const u32 as *const c_void,
            size_of::<u32>() as u32,
        );

        match material {
            BackdropMaterial::Glass => match current_blur_level() {
                BlurLevel::None => {
                    // Pure crystal transparency (0% = 100% invisible glass, 1..100% = smooth tint).
                    let none_bt: DWM_SYSTEMBACKDROP_TYPE = DWMSBT_NONE;
                    let _ = DwmSetWindowAttribute(
                        hwnd,
                        DWMWA_SYSTEMBACKDROP_TYPE,
                        &none_bt as *const DWM_SYSTEMBACKDROP_TYPE as *const c_void,
                        size_of::<DWM_SYSTEMBACKDROP_TYPE>() as u32,
                    );
                    set_accent_policy(hwnd, ACCENT_DISABLED, 0);
                }
                BlurLevel::Soft => {
                    // Light, always-on Acrylic blur on Windows 11 24H2–26H2.
                    // Never pass pure black (0x000000) or alpha < 28 to ACCENT_ENABLE_ACRYLICBLURBEHIND
                    // with DWMSBT_NONE, or DWM collapses it into a solid black rectangle at low opacity.
                    let none_bt: DWM_SYSTEMBACKDROP_TYPE = DWMSBT_NONE;
                    let _ = DwmSetWindowAttribute(
                        hwnd,
                        DWMWA_SYSTEMBACKDROP_TYPE,
                        &none_bt as *const DWM_SYSTEMBACKDROP_TYPE as *const c_void,
                        size_of::<DWM_SYSTEMBACKDROP_TYPE>() as u32,
                    );
                    let op = glass_opacity.min(100) as f32 / 100.0;
                    let alpha = (28.0 + op * 140.0).round().clamp(28.0, 175.0) as u32;
                    // AccentPolicy.gradient_color uses 0xAABBGGRR byte order
                    let bgr: u32 = if dark { 0x0032_2824 } else { 0x00FA_F6F4 };
                    let abgr = (alpha << 24) | bgr;
                    set_accent_policy(hwnd, ACCENT_ENABLE_ACRYLICBLURBEHIND, abgr);
                }
                BlurLevel::Strong => {
                    // Full frosted Acrylic blur with a noticeably denser veil than Soft.
                    let none_bt: DWM_SYSTEMBACKDROP_TYPE = DWMSBT_NONE;
                    let _ = DwmSetWindowAttribute(
                        hwnd,
                        DWMWA_SYSTEMBACKDROP_TYPE,
                        &none_bt as *const DWM_SYSTEMBACKDROP_TYPE as *const c_void,
                        size_of::<DWM_SYSTEMBACKDROP_TYPE>() as u32,
                    );
                    let op = glass_opacity.min(100) as f32 / 100.0;
                    let alpha = (88.0 + op * 167.0).round().clamp(88.0, 255.0) as u32;
                    let bgr: u32 = if dark { 0x0018_1412 } else { 0x00FA_F8F6 };
                    let abgr = (alpha << 24) | bgr;
                    set_accent_policy(hwnd, ACCENT_ENABLE_ACRYLICBLURBEHIND, abgr);
                }
            },
            BackdropMaterial::Acrylic => {
                // Disable DWMWA_SYSTEMBACKDROP_TYPE so it doesn't override our true Acrylic blur
                let none_bt: DWM_SYSTEMBACKDROP_TYPE = DWMSBT_NONE;
                let _ = DwmSetWindowAttribute(
                    hwnd,
                    DWMWA_SYSTEMBACKDROP_TYPE,
                    &none_bt as *const DWM_SYSTEMBACKDROP_TYPE as *const c_void,
                    size_of::<DWM_SYSTEMBACKDROP_TYPE>() as u32,
                );
                // Safe non-zero alpha + non-black RGB prevents Win11 26H2 solid-black fallback
                let op = glass_opacity.min(100) as f32 / 100.0;
                let alpha = (24.0 + op * 231.0).round().clamp(24.0, 255.0) as u32;
                let bgr: u32 = if dark { 0x0018_1412 } else { 0x00FA_F8F6 };
                let abgr = (alpha << 24) | bgr;
                set_accent_policy(hwnd, ACCENT_ENABLE_ACRYLICBLURBEHIND, abgr);
            }
            BackdropMaterial::Mica | BackdropMaterial::MicaAlt | BackdropMaterial::Solid => {
                // Clear any previous AccentPolicy before applying native DWMWA_SYSTEMBACKDROP_TYPE
                set_accent_policy(hwnd, ACCENT_DISABLED, 0);
                let backdrop_type: DWM_SYSTEMBACKDROP_TYPE = match material {
                    BackdropMaterial::Mica => DWMSBT_MAINWINDOW,
                    BackdropMaterial::MicaAlt => DWMSBT_TABBEDWINDOW,
                    _ => DWMSBT_NONE,
                };
                let _ = DwmSetWindowAttribute(
                    hwnd,
                    DWMWA_SYSTEMBACKDROP_TYPE,
                    &backdrop_type as *const DWM_SYSTEMBACKDROP_TYPE as *const c_void,
                    size_of::<DWM_SYSTEMBACKDROP_TYPE>() as u32,
                );
            }
        }
    }
}

/// Applies native Windows 11 frosted Acrylic (`DWMSBT_TRANSIENTWINDOW`) with rounded corners
/// and no system border. Pair with a D2D translucent tint fill in `paint()` so opacity stays
/// silky-smooth and legible across all Windows 11 builds (no low-alpha WCA bleed-through).
pub fn apply_frosted_window_backdrop(hwnd: HWND, dark: bool) {
    unsafe {
        let margins = MARGINS {
            cxLeftWidth: -1,
            cxRightWidth: -1,
            cyTopHeight: -1,
            cyBottomHeight: -1,
        };
        let _ = DwmExtendFrameIntoClientArea(hwnd, &margins);

        let dark_val: u32 = if dark { 1 } else { 0 };
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_USE_IMMERSIVE_DARK_MODE,
            &dark_val as *const u32 as *const c_void,
            size_of::<u32>() as u32,
        );

        let corner_pref: DWM_WINDOW_CORNER_PREFERENCE = DWMWCP_ROUND;
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_WINDOW_CORNER_PREFERENCE,
            &corner_pref as *const DWM_WINDOW_CORNER_PREFERENCE as *const c_void,
            size_of::<DWM_WINDOW_CORNER_PREFERENCE>() as u32,
        );

        let border_color: u32 = DWMWA_COLOR_NONE;
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_BORDER_COLOR,
            &border_color as *const u32 as *const c_void,
            size_of::<u32>() as u32,
        );

        // Disable legacy WCA accent so native DWM frosted Acrylic shines cleanly
        set_accent_policy(hwnd, ACCENT_DISABLED, 0);
        let backdrop_type: DWM_SYSTEMBACKDROP_TYPE = DWMSBT_TRANSIENTWINDOW;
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
