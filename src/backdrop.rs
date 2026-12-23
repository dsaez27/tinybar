use std::ffi::c_void;
use std::mem::size_of;
use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::OnceLock;

use windows::core::{s, w};
use windows::Win32::Foundation::HWND;
use windows::Win32::Graphics::Dwm::{
    DwmExtendFrameIntoClientArea, DwmSetWindowAttribute, DWMSBT_MAINWINDOW, DWMSBT_NONE,
    DWMSBT_TABBEDWINDOW, DWMWA_BORDER_COLOR, DWMWA_COLOR_NONE, DWMWA_SYSTEMBACKDROP_TYPE,
    DWMWA_USE_IMMERSIVE_DARK_MODE, DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_DONOTROUND,
    DWMWCP_ROUND, DWM_SYSTEMBACKDROP_TYPE, DWM_WINDOW_CORNER_PREFERENCE,
};
use windows::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress};
use windows::Win32::System::Registry::{
    RegCloseKey, RegOpenKeyExW, RegQueryValueExW, HKEY, HKEY_CURRENT_USER, KEY_READ, REG_DWORD,
    REG_VALUE_TYPE,
};
use windows::Win32::UI::Controls::MARGINS;

use crate::config::{BackdropMaterial, BarMode, BlurLevel};

static GLOBAL_BLUR_LEVEL: AtomicU8 = AtomicU8::new(0);
static GLOBAL_BLUR_STRENGTH: AtomicU8 = AtomicU8::new(0);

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

pub fn set_blur_strength(strength: u8) {
    GLOBAL_BLUR_STRENGTH.store(strength.min(100), Ordering::Relaxed);
}

pub fn current_blur_strength() -> u8 {
    GLOBAL_BLUR_STRENGTH.load(Ordering::Relaxed).min(100)
}

pub fn should_clear_transparent(material: BackdropMaterial) -> bool {
    should_clear_transparent_with_blur(material, current_blur_strength())
}

fn should_clear_transparent_with_blur(material: BackdropMaterial, blur_strength: u8) -> bool {
    // Native Mica / MicaAlt and DWM ACCENT_ENABLE_ACRYLICBLURBEHIND supply their own
    // backdrop/tint layer when cleared to alpha=0, preventing double-tinting.
    matches!(material, BackdropMaterial::Mica | BackdropMaterial::MicaAlt)
        || (material == BackdropMaterial::Acrylic && blur_strength > 0)
        || (material == BackdropMaterial::Glass && blur_strength >= 50)
}

/// Effective backdrop material & opacity for floating popups (context menu, tray,
/// calendar, start menu, tooltips) so they stay crisp and legible even when the
/// taskbar itself is set to 0% pure crystal Glass without blur.
pub fn popup_backdrop_params(
    material: BackdropMaterial,
    glass_opacity: u8,
) -> (BackdropMaterial, u8) {
    popup_backdrop_params_with_blur(material, current_blur_level(), glass_opacity)
}

fn popup_backdrop_params_with_blur(
    material: BackdropMaterial,
    blur: BlurLevel,
    glass_opacity: u8,
) -> (BackdropMaterial, u8) {
    if material == BackdropMaterial::Glass && blur == BlurLevel::Strong {
        (BackdropMaterial::Acrylic, glass_opacity)
    } else {
        (material, glass_opacity)
    }
}

fn corner_preference_for(mode: BarMode) -> DWM_WINDOW_CORNER_PREFERENCE {
    match mode {
        BarMode::Floating => DWMWCP_ROUND,
        BarMode::Edge => DWMWCP_DONOTROUND,
    }
}

fn system_backdrop_type_for(material: BackdropMaterial) -> DWM_SYSTEMBACKDROP_TYPE {
    match material {
        BackdropMaterial::Mica => DWMSBT_MAINWINDOW,
        BackdropMaterial::MicaAlt => DWMSBT_TABBEDWINDOW,
        _ => DWMSBT_NONE,
    }
}

fn build_acrylic_abgr(dark: bool, blur_strength: u8, glass_opacity: u8) -> u32 {
    let rgb: u32 = if dark { 0x0018_1818 } else { 0x00F2_F2F2 };
    let base_a = (glass_opacity.min(90) as f32 / 100.0) * 180.0;
    let frost_a = (blur_strength.min(100) as f32 / 100.0) * 65.0;
    let a = (base_a + frost_a).round().clamp(1.0, 204.0) as u32;
    (a << 24) | rgb
}

/// Computes `(accent_state, gradient_abgr)` for `SetWindowCompositionAttribute`,
/// or `None` when native DWM backdrop / pure crystal glass should be used.
fn accent_policy_for(
    material: BackdropMaterial,
    blur_strength: u8,
    dark: bool,
    glass_opacity: u8,
) -> Option<(u32, u32)> {
    match material {
        BackdropMaterial::Mica | BackdropMaterial::MicaAlt | BackdropMaterial::Solid => None,
        BackdropMaterial::Glass => match blur_strength.min(100) {
            0 => None,
            1..=49 => Some((ACCENT_ENABLE_BLURBEHIND, 0)),
            _ => Some((
                ACCENT_ENABLE_ACRYLICBLURBEHIND,
                build_acrylic_abgr(dark, blur_strength, glass_opacity),
            )),
        },
        BackdropMaterial::Acrylic => {
            if blur_strength == 0 {
                Some((ACCENT_ENABLE_BLURBEHIND, 0))
            } else {
                Some((
                    ACCENT_ENABLE_ACRYLICBLURBEHIND,
                    build_acrylic_abgr(dark, blur_strength, glass_opacity),
                ))
            }
        }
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
const ACCENT_ENABLE_BLURBEHIND: u32 = 3;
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

        let corner_pref: DWM_WINDOW_CORNER_PREFERENCE = corner_preference_for(mode);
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

        if let Some((state, abgr)) =
            accent_policy_for(material, current_blur_strength(), dark, glass_opacity)
        {
            // Disable DWMWA_SYSTEMBACKDROP_TYPE so it doesn't override our DWM blur / Acrylic.
            // Safe non-zero alpha + non-black RGB prevents Win11 24H2-26H2 solid-black fallback.
            let none_bt: DWM_SYSTEMBACKDROP_TYPE = DWMSBT_NONE;
            let _ = DwmSetWindowAttribute(
                hwnd,
                DWMWA_SYSTEMBACKDROP_TYPE,
                &none_bt as *const DWM_SYSTEMBACKDROP_TYPE as *const c_void,
                size_of::<DWM_SYSTEMBACKDROP_TYPE>() as u32,
            );
            set_accent_policy(hwnd, state, abgr);
        } else {
            // Clear any previous AccentPolicy before applying native DWMWA_SYSTEMBACKDROP_TYPE
            set_accent_policy(hwnd, ACCENT_DISABLED, 0);
            let backdrop_type: DWM_SYSTEMBACKDROP_TYPE = system_backdrop_type_for(material);
            let _ = DwmSetWindowAttribute(
                hwnd,
                DWMWA_SYSTEMBACKDROP_TYPE,
                &backdrop_type as *const DWM_SYSTEMBACKDROP_TYPE as *const c_void,
                size_of::<DWM_SYSTEMBACKDROP_TYPE>() as u32,
            );
        }
    }
}

/// Applies translucent glass window composition (`DwmExtendFrameIntoClientArea(-1)` +
/// `DWMSBT_NONE`) with rounded corners and no system border so D2D premultiplied alpha
/// (`settings_opacity`) stays genuinely translucent without Win11 26H2 opaque collapse.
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

        // Clear WCA accent and use DWMSBT_NONE + DwmExtendFrameIntoClientArea(-1)
        // so Settings's premultiplied D2D tint composites live transparency at settings_opacity.
        set_accent_policy(hwnd, ACCENT_DISABLED, 0);
        let backdrop_type: DWM_SYSTEMBACKDROP_TYPE = DWMSBT_NONE;
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_SYSTEMBACKDROP_TYPE,
            &backdrop_type as *const DWM_SYSTEMBACKDROP_TYPE as *const c_void,
            size_of::<DWM_SYSTEMBACKDROP_TYPE>() as u32,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    static TEST_BLUR_LOCK: Mutex<()> = Mutex::new(());

    #[test]
    fn test_blur_level_atomic_roundtrip() {
        let _guard = TEST_BLUR_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let saved_level = current_blur_level();
        let saved_strength = current_blur_strength();

        set_blur_level(BlurLevel::None);
        set_blur_strength(0);
        assert_eq!(current_blur_level(), BlurLevel::None);
        assert_eq!(current_blur_strength(), 0);
        assert!(!should_clear_transparent(BackdropMaterial::Glass));
        assert!(!should_clear_transparent(BackdropMaterial::Acrylic));
        assert_eq!(
            popup_backdrop_params(BackdropMaterial::Glass, 42),
            (BackdropMaterial::Glass, 42)
        );

        set_blur_level(BlurLevel::Soft);
        set_blur_strength(35);
        assert_eq!(current_blur_level(), BlurLevel::Soft);
        assert_eq!(current_blur_strength(), 35);
        assert!(!should_clear_transparent(BackdropMaterial::Glass));
        assert!(should_clear_transparent(BackdropMaterial::Acrylic));

        set_blur_level(BlurLevel::Strong);
        set_blur_strength(150);
        assert_eq!(current_blur_level(), BlurLevel::Strong);
        assert_eq!(current_blur_strength(), 100);
        assert!(should_clear_transparent(BackdropMaterial::Glass));
        assert_eq!(
            popup_backdrop_params(BackdropMaterial::Glass, 15),
            (BackdropMaterial::Acrylic, 15)
        );

        set_blur_level(saved_level);
        set_blur_strength(saved_strength);
    }

    #[test]
    fn test_should_clear_transparent_all_materials() {
        for strength in [0_u8, 25, 50, 100] {
            assert_eq!(
                should_clear_transparent_with_blur(BackdropMaterial::Acrylic, strength),
                strength > 0
            );
            assert!(should_clear_transparent_with_blur(
                BackdropMaterial::Mica,
                strength
            ));
            assert!(should_clear_transparent_with_blur(
                BackdropMaterial::MicaAlt,
                strength
            ));
            assert!(!should_clear_transparent_with_blur(
                BackdropMaterial::Solid,
                strength
            ));
            assert_eq!(
                should_clear_transparent_with_blur(BackdropMaterial::Glass, strength),
                strength >= 50
            );
        }
    }

    #[test]
    fn test_popup_backdrop_params_promotes_strong_glass_to_acrylic() {
        assert_eq!(
            popup_backdrop_params_with_blur(BackdropMaterial::Glass, BlurLevel::Strong, 0),
            (BackdropMaterial::Acrylic, 0)
        );
        assert_eq!(
            popup_backdrop_params_with_blur(BackdropMaterial::Glass, BlurLevel::Soft, 60),
            (BackdropMaterial::Glass, 60)
        );
        assert_eq!(
            popup_backdrop_params_with_blur(BackdropMaterial::Mica, BlurLevel::Strong, 80),
            (BackdropMaterial::Mica, 80)
        );
        assert_eq!(
            popup_backdrop_params_with_blur(BackdropMaterial::Solid, BlurLevel::Strong, 100),
            (BackdropMaterial::Solid, 100)
        );
    }

    #[test]
    fn test_accent_abgr_prevents_black_collapse_and_clamps_opacity() {
        for mat in [
            BackdropMaterial::Mica,
            BackdropMaterial::MicaAlt,
            BackdropMaterial::Solid,
        ] {
            for strength in [0_u8, 30, 80, 100] {
                assert_eq!(accent_policy_for(mat, strength, true, 0), None);
                assert_eq!(accent_policy_for(mat, strength, false, 255), None);
            }
        }

        assert_eq!(accent_policy_for(BackdropMaterial::Glass, 0, true, 20), None);
        assert_eq!(
            accent_policy_for(BackdropMaterial::Glass, 25, true, 20),
            Some((ACCENT_ENABLE_BLURBEHIND, 0))
        );
        assert_eq!(
            accent_policy_for(BackdropMaterial::Acrylic, 0, false, 20),
            Some((ACCENT_ENABLE_BLURBEHIND, 0))
        );

        for (mat, strength) in [
            (BackdropMaterial::Glass, 50_u8),
            (BackdropMaterial::Glass, 100_u8),
            (BackdropMaterial::Acrylic, 1_u8),
            (BackdropMaterial::Acrylic, 100_u8),
        ] {
            for dark in [true, false] {
                for opacity in [0_u8, 45, 90, 255] {
                    let (state, abgr) =
                        accent_policy_for(mat, strength, dark, opacity).expect("acrylic active");
                    assert_eq!(state, ACCENT_ENABLE_ACRYLICBLURBEHIND);
                    let a = (abgr >> 24) & 0xFF;
                    let rgb = abgr & 0x00FF_FFFF;
                    assert!((1..=204).contains(&a), "alpha out of bounds: {a}");
                    assert_ne!(rgb, 0, "non-black RGB prevents Win11 collapse");
                }
            }
        }
    }

    #[test]
    fn test_system_backdrop_type_and_corner_mapping() {
        assert_eq!(system_backdrop_type_for(BackdropMaterial::Mica), DWMSBT_MAINWINDOW);
        assert_eq!(
            system_backdrop_type_for(BackdropMaterial::MicaAlt),
            DWMSBT_TABBEDWINDOW
        );
        assert_eq!(system_backdrop_type_for(BackdropMaterial::Solid), DWMSBT_NONE);
        assert_eq!(system_backdrop_type_for(BackdropMaterial::Glass), DWMSBT_NONE);
        assert_eq!(system_backdrop_type_for(BackdropMaterial::Acrylic), DWMSBT_NONE);

        assert_eq!(corner_preference_for(BarMode::Floating), DWMWCP_ROUND);
        assert_eq!(corner_preference_for(BarMode::Edge), DWMWCP_DONOTROUND);
    }
}
