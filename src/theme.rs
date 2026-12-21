use std::mem::size_of;
use std::sync::atomic::{AtomicU32, Ordering};

use windows::core::w;
use windows::Win32::Graphics::Direct2D::Common::D2D1_COLOR_F;
use windows::Win32::Graphics::Gdi::{
    GetSysColor, COLOR_BTNFACE, COLOR_GRAYTEXT, COLOR_HIGHLIGHT, COLOR_HIGHLIGHTTEXT,
    COLOR_WINDOW, COLOR_WINDOWTEXT,
};
use windows::Win32::Graphics::DirectWrite::{
    IDWriteFactory, IDWriteTextFormat, DWRITE_TRIMMING, DWRITE_TRIMMING_GRANULARITY_CHARACTER,
    DWRITE_WORD_WRAPPING_NO_WRAP,
};
use windows::Win32::System::Registry::{
    RegCloseKey, RegOpenKeyExW, RegQueryValueExW, HKEY, HKEY_CURRENT_USER, KEY_READ, REG_DWORD,
    REG_VALUE_TYPE,
};

use crate::config::AccentPreset;

/// Unified 2026/2027 Design Tokens (Fluent 2 + Apple Liquid Glass + GNOME HIG).
#[allow(dead_code)]
#[derive(Clone, Copy)]
pub struct ThemePalette {
    pub fg: D2D1_COLOR_F,
    pub muted: D2D1_COLOR_F,
    pub dim: D2D1_COLOR_F,
    pub solid_bg: D2D1_COLOR_F,
    pub glass_tint: D2D1_COLOR_F,
    pub settings_tint: D2D1_COLOR_F,
    pub card_bg: D2D1_COLOR_F,
    pub footer_bg: D2D1_COLOR_F,
    pub hover_bg: D2D1_COLOR_F,
    pub active_bg: D2D1_COLOR_F,
    pub border: D2D1_COLOR_F,
    pub specular_top: D2D1_COLOR_F,
    pub accent: D2D1_COLOR_F,
    pub accent_fg: D2D1_COLOR_F,
    pub switch_off: D2D1_COLOR_F,
    pub danger_hover: D2D1_COLOR_F,
}

pub fn rgba(r: f32, g: f32, b: f32, a: f32) -> D2D1_COLOR_F {
    D2D1_COLOR_F { r, g, b, a }
}

/// Returns `true` if a Direct2D `EndDraw` result failed with `D2DERR_RECREATE_TARGET` (0x8899000C),
/// indicating the device/swapchain was lost (GPU reset, RDP, sleep/wake) and the render target must be recreated.
pub fn is_recreate_target(res: &windows::core::Result<()>) -> bool {
    const D2DERR_RECREATE_TARGET_HR: windows::core::HRESULT =
        windows::core::HRESULT(0x8899_000Cu32 as i32);
    matches!(res, Err(e) if e.code() == D2DERR_RECREATE_TARGET_HR)
}

/// Applies single-line `NO_WRAP` and character-level ellipsis (`…`) trimming to a DirectWrite text format.
pub fn apply_ellipsis_trimming(dwrite: &IDWriteFactory, fmt: &IDWriteTextFormat) {
    unsafe {
        let _ = fmt.SetWordWrapping(DWRITE_WORD_WRAPPING_NO_WRAP);
        if let Ok(ellipsis) = dwrite.CreateEllipsisTrimmingSign(fmt) {
            let trimming = DWRITE_TRIMMING {
                granularity: DWRITE_TRIMMING_GRANULARITY_CHARACTER,
                delimiter: 0,
                delimiterCount: 0,
            };
            let _ = fmt.SetTrimming(&trimming, Some(&ellipsis));
        }
    }
}

/// WCAG 2.x relative luminance for an sRGB color (ignores alpha).
#[cfg(test)]
fn relative_luminance(c: D2D1_COLOR_F) -> f32 {
    fn lin(v: f32) -> f32 {
        let v = v.clamp(0.0, 1.0);
        if v <= 0.04045 {
            v / 12.92
        } else {
            ((v + 0.055) / 1.055).powf(2.4)
        }
    }
    0.2126 * lin(c.r) + 0.7152 * lin(c.g) + 0.0722 * lin(c.b)
}

/// WCAG 2.x contrast ratio between two opaque sRGB colors (`1.0..=21.0`).
#[cfg(test)]
pub fn contrast_ratio(a: D2D1_COLOR_F, b: D2D1_COLOR_F) -> f32 {
    let l1 = relative_luminance(a);
    let l2 = relative_luminance(b);
    let (hi, lo) = if l1 >= l2 { (l1, l2) } else { (l2, l1) };
    (hi + 0.05) / (lo + 0.05)
}

/// 2026/27 spacing scale (4px grid — Fluent 2 + Liquid Glass + GNOME HIG).
pub const SPACE_XS: f32 = 4.0;
pub const SPACE_SM: f32 = 8.0;
pub const SPACE_MD: f32 = 12.0;
pub const SPACE_LG: f32 = 16.0;
pub const SPACE_XL: f32 = 20.0;
pub const SPACE_XXL: f32 = 24.0;
/// Standard page safe-area margin for popover surfaces.
pub const PAGE_MARGIN: f32 = SPACE_XL;
/// Corner radius scale.
pub const RADIUS_SM: f32 = 8.0;
pub const RADIUS_MD: f32 = 12.0;
pub const RADIUS_LG: f32 = 16.0;
/// Standard icon tile (squircle) and the glyph/artwork size inside it.
pub const ICON_TILE: f32 = 40.0;
pub const ICON_INNER: f32 = 26.0;

static CACHED_WIN_ACCENT_ABGR: AtomicU32 = AtomicU32::new(u32::MAX);

pub fn invalidate_accent_cache() {
    CACHED_WIN_ACCENT_ABGR.store(u32::MAX, Ordering::Relaxed);
}

/// Reads the live Windows 11 DWM accent color (`HKCU\Software\Microsoft\Windows\DWM\AccentColor`).
/// Cached in-process (refreshed on `WM_DWMCOLORIZATIONCOLORCHANGED` / `WM_SETTINGCHANGE`).
fn read_windows_accent(dark: bool) -> D2D1_COLOR_F {
    let mut abgr = CACHED_WIN_ACCENT_ABGR.load(Ordering::Relaxed);
    if abgr == u32::MAX {
        abgr = 0;
        unsafe {
            let mut hkey = HKEY::default();
            if RegOpenKeyExW(
                HKEY_CURRENT_USER,
                w!("Software\\Microsoft\\Windows\\DWM"),
                0,
                KEY_READ,
                &mut hkey,
            )
            .is_ok()
            {
                let mut val: u32 = 0;
                let mut size = size_of::<u32>() as u32;
                let mut reg_type = REG_VALUE_TYPE::default();
                let ok = RegQueryValueExW(
                    hkey,
                    w!("AccentColor"),
                    None,
                    Some(&mut reg_type),
                    Some(&mut val as *mut u32 as *mut u8),
                    Some(&mut size),
                )
                .is_ok();
                let _ = RegCloseKey(hkey);
                if ok && reg_type == REG_DWORD && size == size_of::<u32>() as u32 && val != 0 {
                    abgr = val;
                }
            }
        }
        CACHED_WIN_ACCENT_ABGR.store(abgr, Ordering::Relaxed);
    }
    if abgr != 0 {
        let mut r = (abgr & 0xFF) as f32 / 255.0;
        let mut g = ((abgr >> 8) & 0xFF) as f32 / 255.0;
        let mut b = ((abgr >> 16) & 0xFF) as f32 / 255.0;
        if dark {
            let lum = 0.2126 * r + 0.7152 * g + 0.0722 * b;
            if lum < 0.45 {
                let lift = (0.48 - lum).min(0.32);
                r = (r + lift).min(1.0);
                g = (g + lift).min(1.0);
                b = (b + lift).min(1.0);
            }
        }
        return rgba(r, g, b, 1.0);
    }
    if dark {
        rgba(0.30, 0.76, 1.0, 1.0)
    } else {
        rgba(0.0, 0.40, 0.75, 1.0)
    }
}

pub fn accent_color(preset: AccentPreset, dark: bool) -> D2D1_COLOR_F {
    match preset {
        AccentPreset::Windows => read_windows_accent(dark),
        AccentPreset::FluentBlue => {
            if dark {
                rgba(0.30, 0.76, 1.0, 1.0) // #4CC2FF
            } else {
                rgba(0.0, 0.40, 0.75, 1.0)
            }
        }
        AccentPreset::Cyan => {
            if dark {
                rgba(0.13, 0.83, 0.93, 1.0) // #22D3EE
            } else {
                rgba(0.03, 0.57, 0.70, 1.0)
            }
        }
        AccentPreset::Emerald => {
            if dark {
                rgba(0.18, 0.80, 0.46, 1.0) // #2ECC75 (Arke)
            } else {
                rgba(0.09, 0.62, 0.34, 1.0)
            }
        }
        AccentPreset::Lime => {
            if dark {
                rgba(0.64, 0.90, 0.21, 1.0) // #A3E635
            } else {
                rgba(0.32, 0.56, 0.04, 1.0) // WCAG >= 3:1 UI contrast on light surfaces
            }
        }
        AccentPreset::Amber => {
            if dark {
                rgba(0.98, 0.66, 0.16, 1.0) // #FAA829
            } else {
                rgba(0.82, 0.46, 0.04, 1.0)
            }
        }
        AccentPreset::Coral => {
            if dark {
                rgba(0.98, 0.45, 0.24, 1.0) // #FA733D
            } else {
                rgba(0.85, 0.32, 0.10, 1.0)
            }
        }
        AccentPreset::Rose => {
            if dark {
                rgba(0.98, 0.36, 0.52, 1.0) // #FA5C85
            } else {
                rgba(0.84, 0.16, 0.35, 1.0)
            }
        }
        AccentPreset::Violet => {
            if dark {
                rgba(0.68, 0.42, 0.98, 1.0) // #AE6BFA
            } else {
                rgba(0.49, 0.23, 0.84, 1.0)
            }
        }
        AccentPreset::Monochrome => {
            if dark {
                rgba(0.88, 0.90, 0.94, 1.0)
            } else {
                rgba(0.22, 0.24, 0.28, 1.0)
            }
        }
    }
}

fn sys_color(idx: windows::Win32::Graphics::Gdi::SYS_COLOR_INDEX, a: f32) -> D2D1_COLOR_F {
    let c = unsafe { GetSysColor(idx) };
    rgba(
        (c & 0xFF) as f32 / 255.0,
        ((c >> 8) & 0xFF) as f32 / 255.0,
        ((c >> 16) & 0xFF) as f32 / 255.0,
        a,
    )
}

pub fn palette(preset: AccentPreset, dark: bool, glass_opacity: u8) -> ThemePalette {
    if crate::system_info::is_high_contrast() {
        let win = sys_color(COLOR_WINDOW, 1.0);
        let btn = sys_color(COLOR_BTNFACE, 1.0);
        let text = sys_color(COLOR_WINDOWTEXT, 1.0);
        let muted = sys_color(COLOR_GRAYTEXT, 1.0);
        let hi = sys_color(COLOR_HIGHLIGHT, 1.0);
        let hi_fg = sys_color(COLOR_HIGHLIGHTTEXT, 1.0);
        return ThemePalette {
            fg: text,
            muted,
            dim: muted,
            solid_bg: win,
            glass_tint: win,
            settings_tint: win,
            card_bg: btn,
            footer_bg: win,
            hover_bg: rgba(hi.r, hi.g, hi.b, 0.25),
            active_bg: rgba(hi.r, hi.g, hi.b, 0.35),
            border: text,
            specular_top: text,
            accent: hi,
            accent_fg: hi_fg,
            switch_off: btn,
            danger_hover: rgba(hi.r, hi.g, hi.b, 0.50),
        };
    }
    let accent = accent_color(preset, dark);
    let accent_lum = 0.2126 * accent.r + 0.7152 * accent.g + 0.0722 * accent.b;
    let accent_fg = if accent_lum > 0.62 {
        rgba(0.08, 0.09, 0.11, 1.0)
    } else {
        rgba(0.98, 0.99, 1.0, 1.0)
    };
    let op = (glass_opacity.min(100) as f32) / 100.0;

    if dark {
        let settings_op = (op + 0.16).min(0.95);
        ThemePalette {
            fg: rgba(0.955, 0.965, 0.98, 1.0),
            muted: rgba(0.66, 0.685, 0.73, 1.0),
            dim: rgba(0.45, 0.47, 0.53, 0.80),
            solid_bg: rgba(0.105, 0.108, 0.122, 0.99),
            glass_tint: rgba(0.05, 0.055, 0.07, op),
            settings_tint: rgba(0.055, 0.06, 0.075, settings_op),
            card_bg: rgba(1.0, 1.0, 1.0, 0.05),
            footer_bg: rgba(0.0, 0.0, 0.0, 0.18),
            hover_bg: rgba(1.0, 1.0, 1.0, 0.075),
            active_bg: rgba(1.0, 1.0, 1.0, 0.06),
            border: rgba(1.0, 1.0, 1.0, 0.11),
            specular_top: rgba(1.0, 1.0, 1.0, 0.15),
            accent,
            accent_fg,
            switch_off: rgba(1.0, 1.0, 1.0, 0.16),
            danger_hover: rgba(0.88, 0.32, 0.32, 0.34),
        }
    } else {
        let light_op = (op * 0.90).min(0.95);
        let settings_op = (light_op + 0.16).min(0.95);
        ThemePalette {
            fg: rgba(0.085, 0.095, 0.115, 1.0),
            muted: rgba(0.345, 0.365, 0.41, 1.0),
            dim: rgba(0.47, 0.49, 0.54, 0.92),
            solid_bg: rgba(0.955, 0.96, 0.972, 0.99),
            glass_tint: rgba(0.98, 0.985, 1.0, light_op),
            settings_tint: rgba(0.97, 0.975, 0.99, settings_op),
            card_bg: rgba(1.0, 1.0, 1.0, 0.65),
            footer_bg: rgba(0.0, 0.0, 0.0, 0.04),
            hover_bg: rgba(0.0, 0.0, 0.0, 0.055),
            active_bg: rgba(0.0, 0.0, 0.0, 0.045),
            border: rgba(0.0, 0.0, 0.0, 0.095),
            specular_top: rgba(1.0, 1.0, 1.0, 0.45),
            accent,
            accent_fg,
            switch_off: rgba(0.0, 0.0, 0.0, 0.18),
            danger_hover: rgba(0.88, 0.32, 0.32, 0.24),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_wcag_core_text_contrast() {
        for dark in [true, false] {
            let pal = palette(AccentPreset::FluentBlue, dark, 100);
            let fg_ratio = contrast_ratio(pal.fg, pal.solid_bg);
            let muted_ratio = contrast_ratio(pal.muted, pal.solid_bg);
            assert!(
                fg_ratio >= 7.0,
                "dark={dark}: fg contrast {fg_ratio:.2} < 7.0 (AAA)"
            );
            assert!(
                muted_ratio >= 4.5,
                "dark={dark}: muted contrast {muted_ratio:.2} < 4.5 (AA)"
            );
        }
    }

    #[test]
    fn test_wcag_accent_ui_contrast() {
        let presets = [
            AccentPreset::FluentBlue,
            AccentPreset::Cyan,
            AccentPreset::Emerald,
            AccentPreset::Lime,
            AccentPreset::Amber,
            AccentPreset::Coral,
            AccentPreset::Rose,
            AccentPreset::Violet,
            AccentPreset::Monochrome,
        ];
        for dark in [true, false] {
            for p in presets {
                let pal = palette(p, dark, 100);
                let r = contrast_ratio(pal.accent, pal.solid_bg);
                assert!(
                    r >= 3.0,
                    "dark={dark} preset={p:?}: accent contrast {r:.2} < 3.0"
                );
            }
        }
    }
}
