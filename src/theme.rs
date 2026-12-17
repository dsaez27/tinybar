use std::mem::size_of;

use windows::core::w;
use windows::Win32::Graphics::Direct2D::Common::D2D1_COLOR_F;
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

/// Reads the live Windows 11 DWM accent color (`HKCU\Software\Microsoft\Windows\DWM\AccentColor`).
/// Stored as ABGR `u32`. Lightens slightly in dark mode for crisp contrast on dark glass.
fn read_windows_accent(dark: bool) -> D2D1_COLOR_F {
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
            let mut abgr: u32 = 0;
            let mut size = size_of::<u32>() as u32;
            let mut reg_type = REG_VALUE_TYPE::default();
            let ok = RegQueryValueExW(
                hkey,
                w!("AccentColor"),
                None,
                Some(&mut reg_type),
                Some(&mut abgr as *mut u32 as *mut u8),
                Some(&mut size),
            )
            .is_ok();
            let _ = RegCloseKey(hkey);
            if ok && reg_type == REG_DWORD && size == size_of::<u32>() as u32 && abgr != 0 {
                let mut r = (abgr & 0xFF) as f32 / 255.0;
                let mut g = ((abgr >> 8) & 0xFF) as f32 / 255.0;
                let mut b = ((abgr >> 16) & 0xFF) as f32 / 255.0;
                if dark {
                    // Gently lift very dark Windows accents so they stay legible on dark glass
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
        }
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
                rgba(0.0, 0.40, 0.75, 1.0) // #0067C0
            }
        }
        AccentPreset::Emerald => {
            if dark {
                rgba(0.18, 0.80, 0.46, 1.0) // #2ECC75 (Arke)
            } else {
                rgba(0.09, 0.62, 0.34, 1.0)
            }
        }
        AccentPreset::Violet => {
            if dark {
                rgba(0.68, 0.42, 0.98, 1.0) // #AE6BFA
            } else {
                rgba(0.49, 0.23, 0.84, 1.0)
            }
        }
        AccentPreset::Amber => {
            if dark {
                rgba(0.98, 0.66, 0.16, 1.0) // #FAA829
            } else {
                rgba(0.82, 0.46, 0.04, 1.0)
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

pub fn palette(preset: AccentPreset, dark: bool) -> ThemePalette {
    let accent = accent_color(preset, dark);
    let accent_lum = 0.2126 * accent.r + 0.7152 * accent.g + 0.0722 * accent.b;
    let accent_fg = if accent_lum > 0.62 {
        rgba(0.08, 0.09, 0.11, 1.0)
    } else {
        rgba(0.98, 0.99, 1.0, 1.0)
    };

    if dark {
        ThemePalette {
            fg: rgba(0.955, 0.965, 0.98, 1.0),          // #F4F6FA (anti-halation OLED white)
            muted: rgba(0.66, 0.685, 0.73, 1.0),        // #A8AEBA (WCAG AA on dark glass)
            dim: rgba(0.45, 0.47, 0.53, 0.80),
            solid_bg: rgba(0.105, 0.108, 0.122, 0.99),
            glass_tint: rgba(0.055, 0.06, 0.075, 0.32),
            settings_tint: rgba(0.06, 0.065, 0.08, 0.60),
            card_bg: rgba(1.0, 1.0, 1.0, 0.05),
            footer_bg: rgba(0.0, 0.0, 0.0, 0.18),
            hover_bg: rgba(1.0, 1.0, 1.0, 0.075),
            active_bg: rgba(1.0, 1.0, 1.0, 0.06),
            border: rgba(1.0, 1.0, 1.0, 0.11),
            specular_top: rgba(1.0, 1.0, 1.0, 0.15),
            accent,
            accent_fg,
            switch_off: rgba(1.0, 1.0, 1.0, 0.16),
            danger_hover: rgba(0.88, 0.32, 0.32, 0.34), // #E05252 soft danger
        }
    } else {
        ThemePalette {
            fg: rgba(0.085, 0.095, 0.115, 1.0),         // #16181D
            muted: rgba(0.345, 0.365, 0.41, 1.0),       // #585D68
            dim: rgba(0.56, 0.58, 0.63, 0.80),
            solid_bg: rgba(0.955, 0.96, 0.972, 0.99),
            glass_tint: rgba(1.0, 1.0, 1.0, 0.18),
            settings_tint: rgba(0.97, 0.975, 0.99, 0.56),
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
