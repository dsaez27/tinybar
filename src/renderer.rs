use std::collections::HashMap;

use windows::core::{w, Result};
use windows::Win32::Foundation::HWND;
use windows::Win32::Graphics::Direct2D::Common::{
    D2D1_ALPHA_MODE_PREMULTIPLIED, D2D1_PIXEL_FORMAT, D2D_POINT_2F, D2D_RECT_F, D2D_SIZE_U,
};
use windows::Win32::Graphics::Direct2D::{
    D2D1CreateFactory, ID2D1Bitmap, ID2D1Factory, ID2D1HwndRenderTarget, ID2D1SolidColorBrush,
    D2D1_ANTIALIAS_MODE_PER_PRIMITIVE, D2D1_BITMAP_INTERPOLATION_MODE_LINEAR,
    D2D1_DRAW_TEXT_OPTIONS_CLIP, D2D1_FACTORY_TYPE_SINGLE_THREADED,
    D2D1_HWND_RENDER_TARGET_PROPERTIES, D2D1_PRESENT_OPTIONS_NONE, D2D1_RENDER_TARGET_PROPERTIES,
    D2D1_RENDER_TARGET_TYPE_DEFAULT, D2D1_ROUNDED_RECT, D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE,
};
use windows::Win32::Graphics::DirectWrite::{
    DWriteCreateFactory, IDWriteFactory, IDWriteTextFormat, DWRITE_FACTORY_TYPE_SHARED,
    DWRITE_FONT_STRETCH_NORMAL, DWRITE_FONT_STYLE_NORMAL, DWRITE_FONT_WEIGHT_MEDIUM,
    DWRITE_FONT_WEIGHT_NORMAL, DWRITE_PARAGRAPH_ALIGNMENT_CENTER, DWRITE_TEXT_ALIGNMENT_CENTER,
};
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;

use crate::anim;
use crate::config::{BackdropMaterial, BarMode, Config};
use crate::icons::{extract_icon_from_path, IconRgba};
use crate::layout::{ComputedLayout, ElementKind};
use crate::system_info::{NetworkState, SystemSnapshot};
use crate::theme::{apply_ellipsis_trimming, palette, rgba};
use crate::tray::TrayEntry;
use crate::windows_track::{get_or_extract_icon, AppItem};

#[derive(Default)]
pub struct BarAnimState {
    pub hover_x: f32,
    pub hover_y: f32,
    pub hover_w: f32,
    pub hover_h: f32,
    pub hover_alpha: f32,
    pub hover_initialized: bool,
    pub active_ind_x: f32,
    pub active_ind_y: f32,
    pub active_ind_w: f32,
    pub active_ind_alpha: f32,
    pub active_ind_init: bool,
    pub start_lift: f32,
    pub app_lifts: HashMap<String, f32>,
}

impl BarAnimState {
    /// Advances smooth exponential animations. Returns `true` if another frame is needed.
    pub fn step(
        &mut self,
        dt: f32,
        layout: &ComputedLayout,
        apps: &[AppItem],
        hovered: Option<ElementKind>,
    ) -> bool {
        let dt = dt.clamp(0.001, 0.05);
        let speed = 1.0 - (-14.0 * dt).exp();
        let fade_speed = 1.0 - (-12.0 * dt).exp();
        let mut active = false;

        let hovered_item = hovered.and_then(|k| {
            if matches!(k, ElementKind::Separator) {
                None
            } else {
                layout.items.iter().find(|i| i.kind == k)
            }
        });

        if let Some(it) = hovered_item {
            if !self.hover_initialized || self.hover_alpha < 0.02 {
                self.hover_x = it.x;
                self.hover_y = it.y;
                self.hover_w = it.width;
                self.hover_h = it.height;
                self.hover_initialized = true;
            } else {
                self.hover_x += (it.x - self.hover_x) * speed;
                self.hover_y += (it.y - self.hover_y) * speed;
                self.hover_w += (it.width - self.hover_w) * speed;
                self.hover_h += (it.height - self.hover_h) * speed;
            }
            self.hover_alpha += (1.0 - self.hover_alpha) * fade_speed;
            if (it.x - self.hover_x).abs() > 0.15
                || (it.y - self.hover_y).abs() > 0.15
                || (it.width - self.hover_w).abs() > 0.15
                || (it.height - self.hover_h).abs() > 0.15
                || (1.0 - self.hover_alpha).abs() > 0.008
            {
                active = true;
            } else {
                self.hover_x = it.x;
                self.hover_y = it.y;
                self.hover_w = it.width;
                self.hover_h = it.height;
                self.hover_alpha = 1.0;
            }
        } else {
            self.hover_alpha += (0.0 - self.hover_alpha) * fade_speed;
            if self.hover_alpha > 0.008 {
                active = true;
            } else {
                self.hover_alpha = 0.0;
            }
        }

        // Smooth sliding active app accent pill
        let active_item = layout.items.iter().find_map(|it| match it.kind {
            ElementKind::App(idx) => apps
                .get(idx)
                .filter(|a| a.is_active && !a.all_hwnds.is_empty())
                .map(|a| (it, a.all_hwnds.len())),
            _ => None,
        });
        if let Some((it, win_count)) = active_item {
            let tw = if win_count > 1 { 15.0_f32 } else { 12.0_f32 };
            let tx = it.x + (it.width - tw) * 0.5;
            let ty = it.y + it.height - 3.0;
            if !self.active_ind_init || self.active_ind_alpha < 0.02 {
                self.active_ind_x = tx;
                self.active_ind_y = ty;
                self.active_ind_w = tw;
                self.active_ind_alpha = 1.0;
                self.active_ind_init = true;
            } else {
                if anim::step_toward(&mut self.active_ind_x, tx, 13.0, dt, 0.15) {
                    active = true;
                }
                if anim::step_toward(&mut self.active_ind_y, ty, 13.0, dt, 0.15) {
                    active = true;
                }
                if anim::step_toward(&mut self.active_ind_w, tw, 13.0, dt, 0.15) {
                    active = true;
                }
                if anim::step_toward(&mut self.active_ind_alpha, 1.0, 12.0, dt, 0.008) {
                    active = true;
                }
            }
        } else if anim::step_toward(&mut self.active_ind_alpha, 0.0, 12.0, dt, 0.008) {
            active = true;
        }

        // Start icon micro-lift
        let target_start = if hovered == Some(ElementKind::Start) {
            1.0
        } else {
            0.0
        };
        self.start_lift += (target_start - self.start_lift) * speed;
        if (target_start - self.start_lift).abs() > 0.005 {
            active = true;
        } else {
            self.start_lift = target_start;
        }

        // Per-app smooth lift keyed by stable icon_key (never transfers on reorder/close)
        let hovered_key = match hovered {
            Some(ElementKind::App(i)) => apps.get(i).map(|a| a.icon_key.as_str()),
            _ => None,
        };
        if let Some(k) = hovered_key {
            if !self.app_lifts.contains_key(k) {
                self.app_lifts.insert(k.to_string(), 0.0);
            }
        }
        self.app_lifts.retain(|key, val| {
            let target = if hovered_key == Some(key.as_str()) {
                1.0
            } else {
                0.0
            };
            *val += (target - *val) * speed;
            if (target - *val).abs() > 0.005 {
                active = true;
                true
            } else {
                *val = target;
                target > 0.0
            }
        });

        active
    }
}

struct BarBrushes {
    fg: ID2D1SolidColorBrush,
    muted: ID2D1SolidColorBrush,
    hover: ID2D1SolidColorBrush,
    active: ID2D1SolidColorBrush,
    accent: ID2D1SolidColorBrush,
    sep: ID2D1SolidColorBrush,
    border: ID2D1SolidColorBrush,
    top_hl: ID2D1SolidColorBrush,
    low_bat: ID2D1SolidColorBrush,
}

pub struct Renderer {
    hwnd: HWND,
    width_px: u32,
    height_px: u32,
    dpi: f32,
    d2d_factory: ID2D1Factory,
    _dwrite_factory: IDWriteFactory,
    rt: ID2D1HwndRenderTarget,
    text_fmt: IDWriteTextFormat,
    icon_fmt: IDWriteTextFormat,
    small_fmt: IDWriteTextFormat,
    brushes: BarBrushes,
    icon_pixels: HashMap<String, Option<IconRgba>>,
    bitmap_cache: HashMap<String, ID2D1Bitmap>,
    pinned_tray_bitmaps: HashMap<String, Option<ID2D1Bitmap>>,
}

impl Renderer {
    pub fn new(hwnd: HWND, width_px: u32, height_px: u32, dpi: f32) -> Result<Self> {
        unsafe {
            let d2d_factory: ID2D1Factory =
                D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None)?;
            let dwrite_factory: IDWriteFactory = DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)?;

            let rt_props = D2D1_RENDER_TARGET_PROPERTIES {
                r#type: D2D1_RENDER_TARGET_TYPE_DEFAULT,
                pixelFormat: D2D1_PIXEL_FORMAT {
                    format: DXGI_FORMAT_B8G8R8A8_UNORM,
                    alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
                },
                dpiX: dpi,
                dpiY: dpi,
                ..Default::default()
            };

            let hwnd_props = D2D1_HWND_RENDER_TARGET_PROPERTIES {
                hwnd,
                pixelSize: D2D_SIZE_U {
                    width: width_px.max(1),
                    height: height_px.max(1),
                },
                presentOptions: D2D1_PRESENT_OPTIONS_NONE,
            };

            let rt = d2d_factory.CreateHwndRenderTarget(&rt_props, &hwnd_props)?;
            rt.SetDpi(dpi, dpi);
            // Critical on transparent DWM Acrylic/Mica surfaces: grayscale AA prevents jagged ClearType edges
            rt.SetAntialiasMode(D2D1_ANTIALIAS_MODE_PER_PRIMITIVE);
            rt.SetTextAntialiasMode(D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE);

            let text_fmt = dwrite_factory.CreateTextFormat(
                w!("Segoe UI Variable Text"),
                None,
                DWRITE_FONT_WEIGHT_MEDIUM,
                DWRITE_FONT_STYLE_NORMAL,
                DWRITE_FONT_STRETCH_NORMAL,
                12.5,
                w!(""),
            )?;
            let _ = text_fmt.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_CENTER);
            let _ = text_fmt.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER);
            apply_ellipsis_trimming(&dwrite_factory, &text_fmt);

            let icon_fmt = dwrite_factory.CreateTextFormat(
                w!("Segoe Fluent Icons"),
                None,
                DWRITE_FONT_WEIGHT_NORMAL,
                DWRITE_FONT_STYLE_NORMAL,
                DWRITE_FONT_STRETCH_NORMAL,
                14.0,
                w!(""),
            )?;
            let _ = icon_fmt.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_CENTER);
            let _ = icon_fmt.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER);

            let small_fmt = dwrite_factory.CreateTextFormat(
                w!("Segoe UI Variable Text"),
                None,
                DWRITE_FONT_WEIGHT_MEDIUM,
                DWRITE_FONT_STYLE_NORMAL,
                DWRITE_FONT_STRETCH_NORMAL,
                11.5,
                w!(""),
            )?;
            let _ = small_fmt.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_CENTER);
            let _ = small_fmt.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER);
            apply_ellipsis_trimming(&dwrite_factory, &small_fmt);

            let zero = rgba(0.0, 0.0, 0.0, 0.0);
            let brushes = BarBrushes {
                fg: rt.CreateSolidColorBrush(&zero, None)?,
                muted: rt.CreateSolidColorBrush(&zero, None)?,
                hover: rt.CreateSolidColorBrush(&zero, None)?,
                active: rt.CreateSolidColorBrush(&zero, None)?,
                accent: rt.CreateSolidColorBrush(&zero, None)?,
                sep: rt.CreateSolidColorBrush(&zero, None)?,
                border: rt.CreateSolidColorBrush(&zero, None)?,
                top_hl: rt.CreateSolidColorBrush(&rgba(1.0, 1.0, 1.0, 0.14), None)?,
                low_bat: rt.CreateSolidColorBrush(&rgba(0.98, 0.45, 0.24, 1.0), None)?,
            };

            Ok(Self {
                hwnd,
                width_px: width_px.max(1),
                height_px: height_px.max(1),
                dpi,
                d2d_factory,
                _dwrite_factory: dwrite_factory,
                rt,
                text_fmt,
                icon_fmt,
                small_fmt,
                brushes,
                icon_pixels: HashMap::new(),
                bitmap_cache: HashMap::new(),
                pinned_tray_bitmaps: HashMap::new(),
            })
        }
    }

    pub fn resize(&mut self, width_px: u32, height_px: u32, dpi: f32) {
        self.width_px = width_px.max(1);
        self.height_px = height_px.max(1);
        self.dpi = dpi;
        unsafe {
            self.rt.SetDpi(dpi, dpi);
            let _ = self.rt.Resize(&D2D_SIZE_U {
                width: self.width_px,
                height: self.height_px,
            });
        }
    }

    fn recreate_target(&mut self) {
        unsafe {
            let rt_props = D2D1_RENDER_TARGET_PROPERTIES {
                r#type: D2D1_RENDER_TARGET_TYPE_DEFAULT,
                pixelFormat: D2D1_PIXEL_FORMAT {
                    format: DXGI_FORMAT_B8G8R8A8_UNORM,
                    alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
                },
                dpiX: self.dpi,
                dpiY: self.dpi,
                ..Default::default()
            };
            let hwnd_props = D2D1_HWND_RENDER_TARGET_PROPERTIES {
                hwnd: self.hwnd,
                pixelSize: D2D_SIZE_U {
                    width: self.width_px.max(1),
                    height: self.height_px.max(1),
                },
                presentOptions: D2D1_PRESENT_OPTIONS_NONE,
            };
            let Ok(rt) = self.d2d_factory.CreateHwndRenderTarget(&rt_props, &hwnd_props) else {
                return;
            };
            rt.SetDpi(self.dpi, self.dpi);
            rt.SetAntialiasMode(D2D1_ANTIALIAS_MODE_PER_PRIMITIVE);
            rt.SetTextAntialiasMode(D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE);
            let zero = rgba(0.0, 0.0, 0.0, 0.0);
            let (
                Ok(fg),
                Ok(muted),
                Ok(hover),
                Ok(active),
                Ok(accent),
                Ok(sep),
                Ok(border),
                Ok(top_hl),
                Ok(low_bat),
            ) = (
                rt.CreateSolidColorBrush(&zero, None),
                rt.CreateSolidColorBrush(&zero, None),
                rt.CreateSolidColorBrush(&zero, None),
                rt.CreateSolidColorBrush(&zero, None),
                rt.CreateSolidColorBrush(&zero, None),
                rt.CreateSolidColorBrush(&zero, None),
                rt.CreateSolidColorBrush(&zero, None),
                rt.CreateSolidColorBrush(&rgba(1.0, 1.0, 1.0, 0.14), None),
                rt.CreateSolidColorBrush(&rgba(0.98, 0.45, 0.24, 1.0), None),
            )
            else {
                return;
            };
            self.rt = rt;
            self.brushes = BarBrushes {
                fg,
                muted,
                hover,
                active,
                accent,
                sep,
                border,
                top_hl,
                low_bat,
            };
            self.bitmap_cache.clear();
            self.pinned_tray_bitmaps.clear();
            let _ = windows::Win32::Graphics::Gdi::InvalidateRect(self.hwnd, None, false);
        }
    }

    pub fn clear_stale_icons(&mut self, apps: &[AppItem], pinned_tray: &[TrayEntry]) {
        let valid: std::collections::HashSet<&str> =
            apps.iter().map(|a| a.icon_key.as_str()).collect();
        self.bitmap_cache.retain(|k, _| valid.contains(k.as_str()));
        self.icon_pixels.retain(|k, _| valid.contains(k.as_str()));
        let valid_tray: std::collections::HashSet<&str> =
            pinned_tray.iter().map(|e| e.exe_path.as_str()).collect();
        self.pinned_tray_bitmaps
            .retain(|k, _| valid_tray.contains(k.as_str()));
    }

    #[allow(clippy::too_many_arguments)]
    pub fn render(
        &mut self,
        cfg: &Config,
        dark: bool,
        width: f32,
        height: f32,
        layout: &ComputedLayout,
        apps: &[AppItem],
        pinned_tray: &[TrayEntry],
        sys: &SystemSnapshot,
        anim: &BarAnimState,
        hovered: Option<ElementKind>,
    ) {
        let mut pal = palette(cfg.accent, dark, cfg.glass_opacity);
        if matches!(
            cfg.material,
            BackdropMaterial::Glass | BackdropMaterial::Acrylic
        ) && cfg.blur_strength > 0
        {
            let frost = (cfg.blur_strength.min(100) as f32) / 100.0;
            let base = pal.glass_tint;
            // Frosted mist veil: lifts base translucency and adds soft milky diffusion when blur_strength > 0
            let mist = if dark { 0.14 + 0.08 * frost } else { 0.94 };
            let target_a = base.a + (1.0 - base.a) * (frost * 0.42);
            pal.glass_tint = rgba(
                base.r * (1.0 - frost * 0.35) + mist * (frost * 0.35),
                base.g * (1.0 - frost * 0.35) + mist * (frost * 0.35),
                base.b * (1.0 - frost * 0.35) + mist * (frost * 0.35),
                target_a,
            );
            pal.specular_top.a = (pal.specular_top.a + frost * 0.12).min(0.65);
        }
        unsafe {
            self.rt.BeginDraw();

            // Clear background: pure transparent for Acrylic/Strong blur, premultiplied tint for Glass/Mica, opaque for Solid
            if cfg.material == BackdropMaterial::Solid {
                self.rt.Clear(Some(&pal.solid_bg));
            } else if crate::backdrop::should_clear_transparent(cfg.material) {
                self.rt.Clear(Some(&rgba(0.0, 0.0, 0.0, 0.0)));
            } else {
                self.rt.Clear(Some(&pal.glass_tint));
            }

            let hover_bg = rgba(
                pal.hover_bg.r,
                pal.hover_bg.g,
                pal.hover_bg.b,
                pal.hover_bg.a * anim.hover_alpha,
            );
            // Update cached Direct2D brushes in-place (zero COM allocations per frame)
            self.brushes.fg.SetColor(&pal.fg);
            self.brushes.muted.SetColor(&pal.muted);
            self.brushes.hover.SetColor(&hover_bg);
            self.brushes.active.SetColor(&pal.active_bg);
            self.brushes.accent.SetColor(&pal.accent);
            self.brushes.sep.SetColor(&pal.border);
            self.brushes.border.SetColor(&pal.border);
            self.brushes.top_hl.SetColor(&pal.specular_top);
            let low_bat_col = if dark {
                rgba(0.98, 0.45, 0.24, 1.0)
            } else {
                rgba(0.82, 0.24, 0.08, 1.0)
            };
            self.brushes.low_bat.SetColor(&low_bat_col);

            let fg_brush = self.brushes.fg.clone();
            let muted_brush = self.brushes.muted.clone();
            let hover_brush = self.brushes.hover.clone();
            let active_brush = self.brushes.active.clone();
            let accent_brush = self.brushes.accent.clone();
            let sep_brush = self.brushes.sep.clone();
            let low_bat_brush = self.brushes.low_bat.clone();

            // Fluent 2 / Liquid Glass 1px specular glass rim (replaces heavy DWM border/shadow)
            {
                let r = match cfg.mode {
                    BarMode::Floating => 8.0_f32,
                    BarMode::Edge => 4.0_f32,
                };
                let rr = D2D1_ROUNDED_RECT {
                    rect: D2D_RECT_F {
                        left: 0.5,
                        top: 0.5,
                        right: width - 0.5,
                        bottom: height - 0.5,
                    },
                    radiusX: r,
                    radiusY: r,
                };
                self.rt
                    .DrawRoundedRectangle(&rr, &self.brushes.border, 1.0, None);
            }
            // Subtle top specular highlight on both dark and light glass surfaces
            {
                self.rt.DrawLine(
                    D2D_POINT_2F { x: 10.0, y: 0.5 },
                    D2D_POINT_2F {
                        x: width - 10.0,
                        y: 0.5,
                    },
                    &self.brushes.top_hl,
                    1.0,
                    None,
                );
            }

            // Smooth gliding hover pill background (macOS / Fluent feel)
            if anim.hover_alpha > 0.01 {
                let rr = D2D1_ROUNDED_RECT {
                    rect: D2D_RECT_F {
                        left: anim.hover_x,
                        top: anim.hover_y,
                        right: anim.hover_x + anim.hover_w,
                        bottom: anim.hover_y + anim.hover_h,
                    },
                    radiusX: 7.0,
                    radiusY: 7.0,
                };
                self.rt.FillRoundedRectangle(&rr, &hover_brush);
            }

            // Draw each element from Taffy layout
            for item in &layout.items {
                let rect = D2D_RECT_F {
                    left: item.x,
                    top: item.y,
                    right: item.x + item.width,
                    bottom: item.y + item.height,
                };

                match item.kind {
                    ElementKind::Separator => {
                        let cx = item.x + item.width * 0.5;
                        self.rt.DrawLine(
                            D2D_POINT_2F {
                                x: cx,
                                y: item.y + 5.0,
                            },
                            D2D_POINT_2F {
                                x: cx,
                                y: item.y + item.height - 5.0,
                            },
                            &sep_brush,
                            1.0,
                            None,
                        );
                    }
                    ElementKind::Start => {
                        // Crisp vector 2x2 Windows 11 grid icon with gentle micro-scale on hover
                        let lift = anim.start_lift;
                        let cx = item.x + item.width * 0.5;
                        let cy = item.y + item.height * 0.5 - lift * 0.6;
                        let sq = 6.5_f32 * (1.0 + lift * 0.06);
                        let g = 2.0_f32 * (1.0 + lift * 0.06);
                        let start_brush = &accent_brush;
                        let cells = [
                            (cx - g * 0.5 - sq, cy - g * 0.5 - sq),
                            (cx + g * 0.5, cy - g * 0.5 - sq),
                            (cx - g * 0.5 - sq, cy + g * 0.5),
                            (cx + g * 0.5, cy + g * 0.5),
                        ];
                        for (qx, qy) in cells {
                            let rr = D2D1_ROUNDED_RECT {
                                rect: D2D_RECT_F {
                                    left: qx,
                                    top: qy,
                                    right: qx + sq,
                                    bottom: qy + sq,
                                },
                                radiusX: 1.4,
                                radiusY: 1.4,
                            };
                            self.rt.FillRoundedRectangle(&rr, start_brush);
                        }
                    }
                    ElementKind::App(idx) => {
                        if let Some(app) = apps.get(idx) {
                            let lift = anim.app_lifts.get(&app.icon_key).copied().unwrap_or(0.0);
                            if app.is_active {
                                let rr = D2D1_ROUNDED_RECT {
                                    rect,
                                    radiusX: 7.0,
                                    radiusY: 7.0,
                                };
                                self.rt.FillRoundedRectangle(&rr, &active_brush);
                            }

                            // Crisp high-res downsampled app icon clamped to item bounds so icons never protrude
                            let base_sz = (item.height - 12.0)
                                .clamp(14.0, 22.0)
                                .min((item.width - 6.0).max(12.0));
                            let icon_sz = (base_sz * (1.0 + lift * 0.05))
                                .min((item.height - 8.0).max(12.0))
                                .min((item.width - 4.0).max(12.0));
                            let ix = item.x + (item.width - icon_sz) * 0.5;
                            let iy = (item.y + (item.height - icon_sz) * 0.5 - 1.2 - lift * 0.8)
                                .max(item.y + 1.5);

                            let bmp = self.get_or_create_bitmap(app);
                            if let Some(bitmap) = bmp {
                                let dst = D2D_RECT_F {
                                    left: ix,
                                    top: iy,
                                    right: ix + icon_sz,
                                    bottom: iy + icon_sz,
                                };
                                self.rt.DrawBitmap(
                                    &bitmap,
                                    Some(&dst),
                                    1.0,
                                    D2D1_BITMAP_INTERPOLATION_MODE_LINEAR,
                                    None,
                                );
                            } else {
                                let ch = app
                                    .title
                                    .chars()
                                    .next()
                                    .unwrap_or('?')
                                    .to_uppercase()
                                    .to_string();
                                draw_text(&self.rt, &self.text_fmt, &ch, rect, &fg_brush);
                            }

                            // Running / Active indicator: accent pill if active, 1-3 dots if grouped
                            let win_count = app.all_hwnds.len();
                            if win_count > 0 {
                                let ind_y = item.y + item.height - 3.0;
                                if app.is_active {
                                    if win_count > 1 {
                                        // Subtle stacked right edge line (Windows 11 multi-window cue)
                                        let stack_r = D2D_RECT_F {
                                            left: item.x + item.width - 2.5,
                                            top: item.y + 6.0,
                                            right: item.x + item.width - 1.0,
                                            bottom: item.y + item.height - 6.0,
                                        };
                                        let stack_rr = D2D1_ROUNDED_RECT {
                                            rect: stack_r,
                                            radiusX: 0.75,
                                            radiusY: 0.75,
                                        };
                                        self.rt.FillRoundedRectangle(&stack_rr, &muted_brush);
                                    }
                                } else {
                                    let dots = win_count.min(3);
                                    let dot_w = if dots == 1 { 4.5_f32 } else { 3.0_f32 };
                                    let gap = 2.4_f32;
                                    let total_w =
                                        dots as f32 * dot_w + (dots - 1) as f32 * gap;
                                    let start_x = item.x + (item.width - total_w) * 0.5;
                                    for d in 0..dots {
                                        let dx = start_x + d as f32 * (dot_w + gap);
                                        let ind_rr = D2D1_ROUNDED_RECT {
                                            rect: D2D_RECT_F {
                                                left: dx,
                                                top: ind_y,
                                                right: dx + dot_w,
                                                bottom: ind_y + 2.5,
                                            },
                                            radiusX: 1.25,
                                            radiusY: 1.25,
                                        };
                                        self.rt.FillRoundedRectangle(&ind_rr, &muted_brush);
                                    }
                                }
                            }
                        }
                    }
                    ElementKind::SystemTray => {
                        // Segoe Fluent Icons: ChevronUpSmall
                        draw_text(&self.rt, &self.icon_fmt, "\u{E70E}", rect, &fg_brush);
                    }
                    ElementKind::PinnedTray(idx) => {
                        if let Some(entry) = pinned_tray.get(idx) {
                            if !entry.exe_path.is_empty()
                                && !self.pinned_tray_bitmaps.contains_key(&entry.exe_path)
                            {
                                let bmp = extract_icon_from_path(&entry.exe_path)
                                    .and_then(|rgba_img| rgba_img.to_d2d_bitmap(&self.rt));
                                self.pinned_tray_bitmaps.insert(entry.exe_path.clone(), bmp);
                            }
                            let is_hovered = hovered == Some(ElementKind::PinnedTray(idx));
                            let icon_sz = if is_hovered { 17.0_f32 } else { 16.0_f32 };
                            let lift = if is_hovered { -0.8_f32 } else { 0.0_f32 };
                            let ix = item.x + (item.width - icon_sz) * 0.5;
                            let iy = item.y + (item.height - icon_sz) * 0.5 + lift;
                            if let Some(Some(bmp)) = self.pinned_tray_bitmaps.get(&entry.exe_path) {
                                let dst = D2D_RECT_F {
                                    left: ix,
                                    top: iy,
                                    right: ix + icon_sz,
                                    bottom: iy + icon_sz,
                                };
                                self.rt.DrawBitmap(
                                    bmp,
                                    Some(&dst),
                                    1.0,
                                    D2D1_BITMAP_INTERPOLATION_MODE_LINEAR,
                                    None,
                                );
                            } else {
                                let ch = entry
                                    .name
                                    .chars()
                                    .next()
                                    .unwrap_or('•')
                                    .to_uppercase()
                                    .to_string();
                                draw_text(&self.rt, &self.small_fmt, &ch, rect, &fg_brush);
                            }
                        }
                    }
                    ElementKind::Volume => {
                        let glyph = if sys.volume.muted || sys.volume.percent == 0 {
                            "\u{E74F}" // Mute
                        } else if sys.volume.percent < 33 {
                            "\u{E993}" // Volume1
                        } else if sys.volume.percent < 66 {
                            "\u{E994}" // Volume2
                        } else {
                            "\u{E995}" // Volume3
                        };
                        draw_text(&self.rt, &self.icon_fmt, glyph, rect, &fg_brush);
                    }
                    ElementKind::Network => {
                        let brush = match sys.network {
                            NetworkState::Connected => &fg_brush,
                            NetworkState::Disconnected => &muted_brush,
                        };
                        draw_text(&self.rt, &self.icon_fmt, "\u{E701}", rect, brush);
                        // WCAG 1.4.1: non-color slash indicator when disconnected
                        if matches!(sys.network, NetworkState::Disconnected) {
                            let cx = (rect.left + rect.right) * 0.5;
                            let cy = (rect.top + rect.bottom) * 0.5;
                            self.rt.DrawLine(
                                D2D_POINT_2F {
                                    x: cx - 6.5,
                                    y: cy + 5.5,
                                },
                                D2D_POINT_2F {
                                    x: cx + 6.5,
                                    y: cy - 5.5,
                                },
                                &muted_brush,
                                1.5,
                                None,
                            );
                        }
                    }
                    ElementKind::Battery => {
                        if let Some(bat) = sys.battery {
                            // Crisp Segoe Fluent Icons battery/charging glyph + percentage
                            let glyph = if bat.charging {
                                "\u{E945}" // LightningBolt
                            } else if bat.percent >= 80 {
                                "\u{E83F}" // Battery10
                            } else if bat.percent >= 50 {
                                "\u{E856}" // Battery6
                            } else if bat.percent >= 20 {
                                "\u{E853}" // Battery3
                            } else {
                                "\u{E850}" // Battery0
                            };
                            let icon_r = D2D_RECT_F {
                                left: rect.left + 2.0,
                                top: rect.top,
                                right: rect.left + 17.0,
                                bottom: rect.bottom,
                            };
                            let pct_r = D2D_RECT_F {
                                left: rect.left + 19.0,
                                top: rect.top,
                                right: rect.right - 2.0,
                                bottom: rect.bottom,
                            };
                            let low_bat = !bat.charging && bat.percent < 20;
                            let glyph_brush = if bat.charging {
                                &accent_brush
                            } else if low_bat {
                                &low_bat_brush
                            } else {
                                &fg_brush
                            };
                            let text_brush = if low_bat { &low_bat_brush } else { &fg_brush };
                            draw_text(&self.rt, &self.icon_fmt, glyph, icon_r, glyph_brush);
                            let label = format!("{}%", bat.percent);
                            draw_text(&self.rt, &self.small_fmt, &label, pct_r, text_brush);
                        }
                    }
                    ElementKind::Clock => {
                        draw_text(&self.rt, &self.text_fmt, &sys.time_str, rect, &fg_brush);
                    }
                    ElementKind::ShowDesktop => {
                        // Subtle left hairline divider separating the right-end Show Desktop zone
                        self.rt.DrawLine(
                            D2D_POINT_2F {
                                x: item.x + 1.0,
                                y: 8.0,
                            },
                            D2D_POINT_2F {
                                x: item.x + 1.0,
                                y: height - 8.0,
                            },
                            &sep_brush,
                            1.0,
                            None,
                        );
                    }
                }
            }

            // Smooth sliding active app indicator (Windows 11 / macOS style)
            if anim.active_ind_alpha > 0.01 {
                let ind_col = rgba(
                    pal.accent.r,
                    pal.accent.g,
                    pal.accent.b,
                    pal.accent.a * anim.active_ind_alpha,
                );
                self.brushes.accent.SetColor(&ind_col);
                let ind_rr = D2D1_ROUNDED_RECT {
                    rect: D2D_RECT_F {
                        left: anim.active_ind_x,
                        top: anim.active_ind_y,
                        right: anim.active_ind_x + anim.active_ind_w,
                        bottom: anim.active_ind_y + 2.5,
                    },
                    radiusX: 1.25,
                    radiusY: 1.25,
                };
                self.rt.FillRoundedRectangle(&ind_rr, &accent_brush);
            }

            let res = self.rt.EndDraw(None, None);
            if crate::theme::is_recreate_target(&res) {
                self.recreate_target();
            }
        }
    }

    fn get_or_create_bitmap(&mut self, app: &AppItem) -> Option<ID2D1Bitmap> {
        if let Some(bmp) = self.bitmap_cache.get(&app.icon_key) {
            return Some(bmp.clone());
        }
        let rgba = get_or_extract_icon(&mut self.icon_pixels, app)?;
        let bmp = rgba.to_d2d_bitmap(&self.rt)?;
        self.bitmap_cache.insert(app.icon_key.clone(), bmp.clone());
        Some(bmp)
    }
}

unsafe fn draw_text(
    rt: &ID2D1HwndRenderTarget,
    fmt: &IDWriteTextFormat,
    text: &str,
    rect: D2D_RECT_F,
    brush: &windows::Win32::Graphics::Direct2D::ID2D1SolidColorBrush,
) {
    let mut buf = [0u16; 64];
    let mut len = 0usize;
    let mut overflow = false;
    for u in text.encode_utf16() {
        if len < buf.len() {
            buf[len] = u;
            len += 1;
        } else {
            overflow = true;
            break;
        }
    }
    let wide_storage;
    let wide: &[u16] = if overflow {
        wide_storage = text.encode_utf16().collect::<Vec<u16>>();
        &wide_storage
    } else {
        &buf[..len]
    };
    rt.DrawText(
        wide,
        fmt,
        &rect,
        brush,
        D2D1_DRAW_TEXT_OPTIONS_CLIP,
        windows::Win32::Graphics::DirectWrite::DWRITE_MEASURING_MODE_NATURAL,
    );
}

// rgba helper imported from crate::theme

#[cfg(test)]
mod tests {
    use super::*;
    use crate::layout::LayoutItem;

    #[test]
    fn test_bar_anim_converges_including_y_and_height() {
        let mut anim = BarAnimState::default();
        let layout = ComputedLayout {
            items: vec![
                LayoutItem {
                    kind: ElementKind::Clock,
                    x: 100.0,
                    y: 4.0,
                    width: 52.0,
                    height: 32.0,
                },
                LayoutItem {
                    kind: ElementKind::ShowDesktop,
                    x: 156.0,
                    y: 0.0,
                    width: 16.0,
                    height: 40.0,
                },
            ],
            content_width: 172.0,
        };
        // Settle on Clock first
        for _ in 0..40 {
            anim.step(0.016, &layout, &[], Some(ElementKind::Clock));
        }
        assert!((anim.hover_x - 100.0).abs() < 0.01);
        assert!((anim.hover_h - 32.0).abs() < 0.01);

        // Glide to ShowDesktop (different y and height) and verify convergence
        let mut still_running = false;
        for _ in 0..60 {
            still_running = anim.step(0.016, &layout, &[], Some(ElementKind::ShowDesktop));
        }
        assert!(!still_running, "animation should settle for 0% idle CPU");
        assert!((anim.hover_y - 0.0).abs() < 0.01);
        assert!((anim.hover_h - 40.0).abs() < 0.01);
    }
}
