use std::ffi::c_void;
use std::mem::size_of;
use std::os::windows::ffi::OsStrExt;
use std::path::Path;

use windows::core::PCWSTR;
use windows::Win32::Foundation::{HWND, LPARAM, SIZE, WPARAM};
use windows::Win32::Graphics::Direct2D::Common::{
    D2D1_ALPHA_MODE_PREMULTIPLIED, D2D1_PIXEL_FORMAT, D2D_SIZE_U,
};
use windows::Win32::Graphics::Direct2D::{
    ID2D1Bitmap, ID2D1HwndRenderTarget, D2D1_BITMAP_PROPERTIES,
};
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;
use windows::Win32::Graphics::Gdi::{
    CreateCompatibleDC, DeleteDC, DeleteObject, GetDIBits, GetObjectW, SelectObject, BITMAP,
    BITMAPINFO, BITMAPINFOHEADER, BI_RGB, DIB_RGB_COLORS, HBITMAP,
};
use windows::Win32::Storage::FileSystem::FILE_FLAGS_AND_ATTRIBUTES;
use windows::Win32::UI::Controls::{IImageList, ILD_TRANSPARENT};
use windows::Win32::UI::Shell::{
    IShellItem, IShellItemImageFactory, SHCreateItemFromParsingName, SHGetFileInfoW,
    SHGetImageList, SHFILEINFOW, SHGFI_ICON, SHGFI_LARGEICON, SHGFI_SYSICONINDEX, SHIL_EXTRALARGE,
    SIIGBF_ICONONLY,
};
use windows::core::Interface;
use windows::Win32::UI::WindowsAndMessaging::{
    DestroyIcon, GetClassLongPtrW, GetIconInfo, SendMessageTimeoutW, GCLP_HICON, GCLP_HICONSM,
    HICON, ICONINFO, ICON_BIG, SMTO_ABORTIFHUNG, WM_GETICON,
};

#[derive(Clone)]
pub struct IconRgba {
    pub width: u32,
    pub height: u32,
    /// Premultiplied BGRA pixels ready for Direct2D
    pub bgra: Vec<u8>,
}

impl IconRgba {
    pub fn to_d2d_bitmap(&self, rt: &ID2D1HwndRenderTarget) -> Option<ID2D1Bitmap> {
        let props = D2D1_BITMAP_PROPERTIES {
            pixelFormat: D2D1_PIXEL_FORMAT {
                format: DXGI_FORMAT_B8G8R8A8_UNORM,
                alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
            },
            dpiX: 96.0,
            dpiY: 96.0,
        };
        unsafe {
            rt.CreateBitmap(
                D2D_SIZE_U {
                    width: self.width,
                    height: self.height,
                },
                Some(self.bgra.as_ptr() as *const c_void),
                self.width * 4,
                &props,
            )
            .ok()
        }
    }
}

/// Extracts a crisp high-res icon from a `shell:AppsFolder\<AUMID>` UWP app via IShellItemImageFactory.
pub fn extract_icon_from_shell_item(parsing_name: &str) -> Option<IconRgba> {
    let wide: Vec<u16> = parsing_name
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();
    unsafe {
        let item: IShellItem =
            SHCreateItemFromParsingName(PCWSTR(wide.as_ptr()), None).ok()?;
        let factory: IShellItemImageFactory = item.cast().ok()?;
        let hbm = factory
            .GetImage(SIZE { cx: 64, cy: 64 }, SIIGBF_ICONONLY)
            .ok()?;
        let res = hbitmap_to_premultiplied_bgra(hbm);
        let _ = DeleteObject(hbm);
        res
    }
}

fn is_valid_icon_dimensions(width: i32, height: i32) -> Option<(u32, u32)> {
    let w = width.max(0) as u32;
    let h = height.max(0) as u32;
    if w == 0 || h == 0 || w > 256 || h > 256 {
        None
    } else {
        Some((w, h))
    }
}

/// Converts straight-alpha BGRA pixels to premultiplied BGRA if any channel exceeds alpha.
/// Returns `true` when premultiplication was performed.
fn premultiply_bgra_if_straight(pixels: &mut [u8]) -> bool {
    let needs_premultiply = pixels
        .as_chunks::<4>()
        .0
        .iter()
        .any(|px| px[0] > px[3] || px[1] > px[3] || px[2] > px[3]);
    if needs_premultiply {
        for px in pixels.as_chunks_mut::<4>().0 {
            let a = px[3] as u32;
            px[0] = ((px[0] as u32 * a + 127) / 255) as u8;
            px[1] = ((px[1] as u32 * a + 127) / 255) as u8;
            px[2] = ((px[2] as u32 * a + 127) / 255) as u8;
        }
    }
    needs_premultiply
}

/// Applies a legacy 1-bit-expanded DIB mask to a non-alpha BGRA buffer so
/// masked background pixels become transparent instead of opaque black.
fn apply_icon_mask_to_bgra(pixels: &mut [u8], mask_pixels: &[u8]) {
    for (px, mpx) in pixels
        .as_chunks_mut::<4>()
        .0
        .iter_mut()
        .zip(mask_pixels.as_chunks::<4>().0.iter())
    {
        if mpx[0] == 0 {
            px[3] = 255;
        } else {
            px[0] = 0;
            px[1] = 0;
            px[2] = 0;
            px[3] = 0;
        }
    }
}

fn is_shell_parsing_path(path: &str) -> bool {
    path.get(..6)
        .is_some_and(|p| p.eq_ignore_ascii_case("shell:"))
}

fn is_generic_host_exe(exe_path: &str) -> bool {
    let lower_exe = exe_path.to_lowercase();
    lower_exe.ends_with("\\applicationframehost.exe")
        || lower_exe.ends_with("\\javaw.exe")
        || lower_exe.ends_with("\\java.exe")
        || lower_exe.ends_with("\\pythonw.exe")
        || lower_exe.ends_with("\\python.exe")
}

unsafe fn hbitmap_to_premultiplied_bgra(hbm: HBITMAP) -> Option<IconRgba> {
    if hbm.is_invalid() {
        return None;
    }
    let mut bmp = BITMAP::default();
    if GetObjectW(
        hbm,
        size_of::<BITMAP>() as i32,
        Some(&mut bmp as *mut BITMAP as *mut c_void),
    ) == 0
    {
        return None;
    }
    let (width, height) = is_valid_icon_dimensions(bmp.bmWidth, bmp.bmHeight)?;
    let hdc = CreateCompatibleDC(None);
    if hdc.is_invalid() {
        return None;
    }
    let mut bmi = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: width as i32,
            biHeight: -(height as i32),
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        },
        ..Default::default()
    };
    let mut pixels = vec![0u8; (width * height * 4) as usize];
    let old = SelectObject(hdc, hbm);
    let lines = GetDIBits(
        hdc,
        hbm,
        0,
        height,
        Some(pixels.as_mut_ptr() as *mut c_void),
        &mut bmi,
        DIB_RGB_COLORS,
    );
    SelectObject(hdc, old);
    let _ = DeleteDC(hdc);
    if lines == 0 {
        return None;
    }
    // IShellItemImageFactory returns already-premultiplied 32-bit BGRA; only premultiply if straight alpha is detected.
    premultiply_bgra_if_straight(&mut pixels);
    Some(IconRgba {
        width,
        height,
        bgra: pixels,
    })
}

/// Extracts a high-resolution (48x48 preferred) icon from a file / .lnk / .exe path
/// using the Windows Shell ExtraLarge ImageList (avoids blurry 16x16 icons).
pub fn extract_icon_from_path(path: &str) -> Option<IconRgba> {
    if path.is_empty() {
        return None;
    }
    if is_shell_parsing_path(path) {
        return extract_icon_from_shell_item(path);
    }
    let wide: Vec<u16> = Path::new(path)
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();

    unsafe {
        // 1. Try SHIL_EXTRALARGE (48x48) from system image list for crisp HiDPI downsampling
        let mut shfi = SHFILEINFOW::default();
        let res = SHGetFileInfoW(
            PCWSTR(wide.as_ptr()),
            FILE_FLAGS_AND_ATTRIBUTES(0),
            Some(&mut shfi),
            size_of::<SHFILEINFOW>() as u32,
            SHGFI_SYSICONINDEX,
        );
        if res != 0 {
            if let Ok(img_list) = SHGetImageList::<IImageList>(SHIL_EXTRALARGE as i32) {
                if let Ok(hicon) = img_list.GetIcon(shfi.iIcon, ILD_TRANSPARENT.0) {
                    if !hicon.is_invalid() {
                        let rgba = hicon_to_premultiplied_bgra(hicon);
                        let _ = DestroyIcon(hicon);
                        if rgba.is_some() {
                            return rgba;
                        }
                    }
                }
            }
        }

        // 2. Fallback: SHGFI_LARGEICON (32x32)
        let mut shfi2 = SHFILEINFOW::default();
        let res2 = SHGetFileInfoW(
            PCWSTR(wide.as_ptr()),
            FILE_FLAGS_AND_ATTRIBUTES(0),
            Some(&mut shfi2),
            size_of::<SHFILEINFOW>() as u32,
            SHGFI_ICON | SHGFI_LARGEICON,
        );
        if res2 != 0 && !shfi2.hIcon.is_invalid() {
            let rgba = hicon_to_premultiplied_bgra(shfi2.hIcon);
            let _ = DestroyIcon(shfi2.hIcon);
            return rgba;
        }
    }
    None
}

/// Extracts the highest-resolution icon available for a running window:
/// for regular desktop apps with a known `exe_path`, extracts the high-res 48x48
/// Shell icon first (avoiding a 50ms cross-process `WM_GETICON` stall); for generic
/// host EXEs (UWP `ApplicationFrameHost.exe`, Java/Python hosts) or empty/failed
/// `exe_path`, queries `WM_GETICON(ICON_BIG)` / class icon and falls back to `exe_path`.
pub fn extract_icon_for_window(hwnd: Option<HWND>, exe_path: &str) -> Option<IconRgba> {
    let is_generic_host = is_generic_host_exe(exe_path);

    if !is_generic_host && !exe_path.is_empty() {
        if let Some(icon) = extract_icon_from_path(exe_path) {
            return Some(icon);
        }
    }

    let hwnd_icon = hwnd.and_then(|h| unsafe {
        let mut hicon = HICON::default();
        let mut result: usize = 0;
        if SendMessageTimeoutW(
            h,
            WM_GETICON,
            WPARAM(ICON_BIG as usize),
            LPARAM(0),
            SMTO_ABORTIFHUNG,
            50,
            Some(&mut result),
        )
        .0 != 0
            && result != 0
        {
            hicon = HICON(result as *mut c_void);
        }
        if hicon.is_invalid() {
            let raw = GetClassLongPtrW(h, GCLP_HICON);
            if raw != 0 {
                hicon = HICON(raw as *mut c_void);
            }
        }
        if hicon.is_invalid() {
            let raw = GetClassLongPtrW(h, GCLP_HICONSM);
            if raw != 0 {
                hicon = HICON(raw as *mut c_void);
            }
        }
        if !hicon.is_invalid() {
            hicon_to_premultiplied_bgra(hicon)
        } else {
            None
        }
    });

    if hwnd_icon.is_some() {
        return hwnd_icon;
    }

    if is_generic_host && !exe_path.is_empty() {
        return extract_icon_from_path(exe_path);
    }

    None
}

/// Converts an HICON into clean premultiplied BGRA pixels, properly handling both
/// 32-bit ARGB icons and legacy mask-based icons (using hbmMask so edges never have black halos).
pub fn hicon_to_premultiplied_bgra(hicon: HICON) -> Option<IconRgba> {
    unsafe {
        let mut info = ICONINFO::default();
        if GetIconInfo(hicon, &mut info).is_err() {
            return None;
        }
        let hbm_color = info.hbmColor;
        let hbm_mask = info.hbmMask;

        let result = (|| {
            if hbm_color.is_invalid() {
                return None;
            }
            let mut bmp = BITMAP::default();
            if GetObjectW(
                hbm_color,
                size_of::<BITMAP>() as i32,
                Some(&mut bmp as *mut BITMAP as *mut c_void),
            ) == 0
            {
                return None;
            }
            let (width, height) = is_valid_icon_dimensions(bmp.bmWidth, bmp.bmHeight)?;

            let hdc = CreateCompatibleDC(None);
            if hdc.is_invalid() {
                return None;
            }

            let mut bmi = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: width as i32,
                    biHeight: -(height as i32), // top-down
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: BI_RGB.0,
                    ..Default::default()
                },
                ..Default::default()
            };

            let mut pixels = vec![0u8; (width * height * 4) as usize];
            let old = SelectObject(hdc, hbm_color);
            let lines = GetDIBits(
                hdc,
                hbm_color,
                0,
                height,
                Some(pixels.as_mut_ptr() as *mut c_void),
                &mut bmi,
                DIB_RGB_COLORS,
            );
            SelectObject(hdc, old);

            if lines == 0 {
                let _ = DeleteDC(hdc);
                return None;
            }

            let has_alpha = pixels.as_chunks::<4>().0.iter().any(|px| px[3] != 0);
            if !has_alpha && !hbm_mask.is_invalid() {
                // Read transparency mask so non-alpha icons don't get black boxes
                let mut mask_pixels = vec![0u8; (width * height * 4) as usize];
                let old_m = SelectObject(hdc, hbm_mask);
                let m_lines = GetDIBits(
                    hdc,
                    hbm_mask,
                    0,
                    height,
                    Some(mask_pixels.as_mut_ptr() as *mut c_void),
                    &mut bmi,
                    DIB_RGB_COLORS,
                );
                SelectObject(hdc, old_m);
                if m_lines != 0 {
                    apply_icon_mask_to_bgra(&mut pixels, &mask_pixels);
                }
            } else if has_alpha {
                // Only premultiply if straight alpha is detected (avoids darkening already-premultiplied Shell icons)
                premultiply_bgra_if_straight(&mut pixels);
            }

            let _ = DeleteDC(hdc);

            Some(IconRgba {
                width,
                height,
                bgra: pixels,
            })
        })();

        if !hbm_color.is_invalid() {
            let _ = DeleteObject(hbm_color);
        }
        if !hbm_mask.is_invalid() {
            let _ = DeleteObject(hbm_mask);
        }

        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_premultiply_bgra_converts_straight_alpha_pixels() {
        let mut pixels = vec![
            200, 100, 50, 128, // straight alpha (~50%)
            255, 128, 0, 255, // opaque
            255, 255, 255, 0, // fully transparent with nonzero RGB
        ];
        assert!(premultiply_bgra_if_straight(&mut pixels));
        assert_eq!(&pixels[0..4], &[100, 50, 25, 128]);
        assert_eq!(&pixels[4..8], &[255, 128, 0, 255]);
        assert_eq!(&pixels[8..12], &[0, 0, 0, 0]);
    }

    #[test]
    fn test_premultiply_bgra_preserves_already_premultiplied_pixels() {
        let original = vec![
            50, 25, 10, 128, // already premultiplied (all channels <= alpha)
            0, 0, 0, 0, // transparent
            200, 200, 200, 255,
        ];
        let mut pixels = original.clone();
        assert!(!premultiply_bgra_if_straight(&mut pixels));
        assert_eq!(pixels, original);
    }

    #[test]
    fn test_apply_icon_mask_clears_masked_pixels_and_sets_opaque() {
        let mut pixels = vec![
            10, 20, 30, 0, // unmasked foreground pixel
            40, 50, 60, 0, // masked background pixel
        ];
        let mask = vec![
            0, 0, 0, 0, // 0 => foreground
            255, 255, 255, 0, // nonzero => transparent
        ];
        apply_icon_mask_to_bgra(&mut pixels, &mask);
        assert_eq!(&pixels[0..4], &[10, 20, 30, 255]);
        assert_eq!(&pixels[4..8], &[0, 0, 0, 0]);
    }

    #[test]
    fn test_is_generic_host_exe_and_shell_path_detection() {
        assert!(is_generic_host_exe(
            r"C:\Windows\System32\ApplicationFrameHost.exe"
        ));
        assert!(is_generic_host_exe(r"C:\Program Files\Java\bin\JAVAW.EXE"));
        assert!(is_generic_host_exe(r"C:\Python312\pythonw.exe"));
        assert!(!is_generic_host_exe(r"C:\Windows\System32\notepad.exe"));
        assert!(!is_generic_host_exe(""));

        assert!(is_shell_parsing_path("shell:AppsFolder\\Microsoft.WindowsCalculator_8wekyb3d8bbwe!App"));
        assert!(is_shell_parsing_path("SHELL:AppsFolder\\Foo"));
        assert!(!is_shell_parsing_path(r"C:\Windows\explorer.exe"));
        assert!(!is_shell_parsing_path("sh"));
    }

    #[test]
    fn test_empty_paths_and_icon_dimensions_guard() {
        assert!(extract_icon_from_path("").is_none());
        assert!(extract_icon_for_window(None, "").is_none());

        assert_eq!(is_valid_icon_dimensions(48, 48), Some((48, 48)));
        assert_eq!(is_valid_icon_dimensions(1, 256), Some((1, 256)));
        assert_eq!(is_valid_icon_dimensions(0, 48), None);
        assert_eq!(is_valid_icon_dimensions(-16, 48), None);
        assert_eq!(is_valid_icon_dimensions(257, 48), None);
        assert_eq!(is_valid_icon_dimensions(48, 300), None);
    }
}
