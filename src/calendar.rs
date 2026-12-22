use std::cell::RefCell;
use std::mem::size_of;
use std::sync::atomic::{AtomicIsize, Ordering};
use std::time::Instant;

use windows::core::w;
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Direct2D::Common::{
    D2D1_ALPHA_MODE_PREMULTIPLIED, D2D1_COLOR_F, D2D1_PIXEL_FORMAT, D2D_POINT_2F, D2D_RECT_F,
    D2D_SIZE_U,
};
use windows::Win32::Graphics::Direct2D::{
    D2D1CreateFactory, ID2D1Factory, ID2D1HwndRenderTarget, ID2D1SolidColorBrush,
    D2D1_ANTIALIAS_MODE_PER_PRIMITIVE, D2D1_DRAW_TEXT_OPTIONS_CLIP, D2D1_DRAW_TEXT_OPTIONS_NONE,
    D2D1_ELLIPSE, D2D1_FACTORY_TYPE_SINGLE_THREADED, D2D1_HWND_RENDER_TARGET_PROPERTIES,
    D2D1_PRESENT_OPTIONS_NONE, D2D1_RENDER_TARGET_PROPERTIES, D2D1_RENDER_TARGET_TYPE_DEFAULT,
    D2D1_ROUNDED_RECT, D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE,
};
use windows::Win32::Graphics::DirectWrite::{
    DWriteCreateFactory, IDWriteFactory, IDWriteTextFormat, DWRITE_FACTORY_TYPE_SHARED,
    DWRITE_FONT_STRETCH_NORMAL, DWRITE_FONT_STYLE_NORMAL, DWRITE_FONT_WEIGHT_MEDIUM,
    DWRITE_FONT_WEIGHT_NORMAL, DWRITE_FONT_WEIGHT_SEMI_BOLD, DWRITE_MEASURING_MODE_NATURAL,
    DWRITE_PARAGRAPH_ALIGNMENT_CENTER, DWRITE_TEXT_ALIGNMENT_CENTER,
    DWRITE_TEXT_ALIGNMENT_LEADING, DWRITE_WORD_WRAPPING_NO_WRAP,
};
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;
use windows::Win32::Graphics::Gdi::{InvalidateRect, ValidateRect};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::SystemInformation::GetLocalTime;
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, TrackMouseEvent, TME_LEAVE, TRACKMOUSEEVENT, VK_DOWN, VK_ESCAPE, VK_LEFT,
    VK_RETURN, VK_RIGHT, VK_SHIFT, VK_SPACE, VK_TAB, VK_UP,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CallNextHookEx, CreateWindowExW, DefWindowProcW, DestroyWindow, GetClassNameW, GetWindowRect,
    IsWindowVisible, KillTimer, LoadCursorW, PostMessageW, RegisterClassExW, SetTimer,
    SetWindowPos, SetWindowsHookExW, ShowWindow, UnhookWindowsHookEx, WindowFromPoint, CS_HREDRAW,
    CS_VREDRAW, HHOOK, HWND_TOPMOST, IDC_ARROW, MSLLHOOKSTRUCT, SWP_NOACTIVATE, SWP_NOSIZE,
    SWP_SHOWWINDOW, SW_HIDE, SW_SHOW, WH_MOUSE_LL, WM_APP, WM_ERASEBKGND, WM_KEYDOWN,
    WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MBUTTONDOWN, WM_MOUSEMOVE, WM_MOUSEWHEEL, WM_NCACTIVATE,
    WM_PAINT, WM_RBUTTONDOWN, WM_TIMER, WM_XBUTTONDOWN, WNDCLASSEXW, WS_EX_TOOLWINDOW,
    WS_EX_TOPMOST, WS_POPUP,
};

use crate::backdrop;
use crate::config::{AccentPreset, BackdropMaterial, BarMode};
use crate::system_info::open_calendar_center;
use crate::taskbar_native;
use crate::theme::palette;

const CAL_W: f32 = 328.0;
const CAL_H: f32 = 382.0;
const WM_MOUSELEAVE: u32 = 0x02A3;
const WM_DPICHANGED: u32 = 0x02E0;
const WM_CAL_DISMISS: u32 = WM_APP + 0x40;
const TIMER_CAL_ANIM: usize = 12;
const BAR_WINDOW_CLASS: &str = "TinyBarWindowClass";
const CAL_WINDOW_CLASS: &str = "TinyCalendarClass";

/// Raw HWND of the visible calendar for the low-level mouse hook (0 when hidden).
/// Atomics keep the hook callback free of `RefCell` borrows.
static CAL_HOOK_HWND: AtomicIsize = AtomicIsize::new(0);
static CAL_MOUSE_HOOK: AtomicIsize = AtomicIsize::new(0);

#[derive(Clone, Copy, PartialEq, Eq)]
enum CalHit {
    PrevMonth,
    NextMonth,
    TodayBtn,
    DayCell(usize),
    NotificationsBtn,
}

#[derive(Clone, Copy)]
struct DayCell {
    year: i32,
    month: u32,
    day: u32,
    in_current_month: bool,
}

struct CalendarState {
    hwnd: HWND,
    dpi: f32,
    ui_scale: f32,
    material: BackdropMaterial,
    accent: AccentPreset,
    glass_opacity: u8,
    dark: bool,
    d2d: ID2D1Factory,
    _dwrite: IDWriteFactory,
    rt: ID2D1HwndRenderTarget,
    px_w: u32,
    px_h: u32,
    weekday_big_fmt: IDWriteTextFormat,
    date_big_fmt: IDWriteTextFormat,
    month_fmt: IDWriteTextFormat,
    dow_fmt: IDWriteTextFormat,
    day_fmt: IDWriteTextFormat,
    small_fmt: IDWriteTextFormat,
    icon_fmt: IDWriteTextFormat,
    view_year: i32,
    view_month: u32,
    today_year: i32,
    today_month: u32,
    today_day: u32,
    today_dow: u16,
    selected: Option<(i32, u32, u32)>,
    cells: Vec<DayCell>,
    hovered: Option<CalHit>,
    pressed: Option<CalHit>,
    focus_btn: Option<u8>,
    tracking_mouse: bool,
    wheel_accum: i32,
    target_x: i32,
    target_y: i32,
    slide_px: i32,
    anim_start: Instant,
}

thread_local! {
    static CAL_STATE: RefCell<Option<CalendarState>> = const { RefCell::new(None) };
}

fn is_leap_year(y: i32) -> bool {
    (y % 4 == 0 && y % 100 != 0) || (y % 400 == 0)
}

fn days_in_month(y: i32, m: u32) -> u32 {
    match m {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 => {
            if is_leap_year(y) {
                29
            } else {
                28
            }
        }
        _ => 30,
    }
}

/// Sakamoto's algorithm: returns 0 = Monday .. 6 = Sunday (ISO / GNOME week order).
fn weekday_mon0(y: i32, m: u32, d: u32) -> usize {
    const T: [i32; 12] = [0, 3, 2, 5, 0, 3, 5, 1, 4, 6, 2, 4];
    let mut yy = y;
    if m < 3 {
        yy -= 1;
    }
    let sun0 = (yy + yy / 4 - yy / 100 + yy / 400 + T[(m - 1) as usize] + d as i32) % 7;
    let sun0 = ((sun0 + 7) % 7) as usize;
    (sun0 + 6) % 7
}

/// Exact ISO-8601 week number (handles year boundaries like 2021-01-01 -> week 53 of 2020).
fn iso_week_number(y: i32, m: u32, d: u32) -> u32 {
    let day_of_year = |yy: i32, mm: u32, dd: u32| -> i32 {
        let mut doy = dd as i32;
        for k in 1..mm {
            doy += days_in_month(yy, k) as i32;
        }
        doy
    };
    let doy = day_of_year(y, m, d);
    let dow = weekday_mon0(y, m, d) as i32 + 1; // 1 (Mon) .. 7 (Sun)
    // Shift to the Thursday of the same ISO week
    let thursday_doy = doy + (4 - dow);
    if thursday_doy < 1 {
        // Belongs to last week of previous year
        let prev_year = y - 1;
        let prev_days = if is_leap_year(prev_year) { 366 } else { 365 };
        let prev_thu_doy = prev_days + thursday_doy;
        ((prev_thu_doy - 1) / 7 + 1) as u32
    } else {
        let cur_days = if is_leap_year(y) { 366 } else { 365 };
        if thursday_doy > cur_days {
            // Belongs to week 1 of next year
            1
        } else {
            ((thursday_doy - 1) / 7 + 1) as u32
        }
    }
}

fn month_name_es(m: u32) -> &'static str {
    match m {
        1 => "Enero",
        2 => "Febrero",
        3 => "Marzo",
        4 => "Abril",
        5 => "Mayo",
        6 => "Junio",
        7 => "Julio",
        8 => "Agosto",
        9 => "Septiembre",
        10 => "Octubre",
        11 => "Noviembre",
        12 => "Diciembre",
        _ => "",
    }
}

fn weekday_name_es(wday_sun0: u16) -> &'static str {
    match wday_sun0 {
        0 => "Domingo",
        1 => "Lunes",
        2 => "Martes",
        3 => "Miércoles",
        4 => "Jueves",
        5 => "Viernes",
        6 => "Sábado",
        _ => "",
    }
}

fn build_month_cells(year: i32, month: u32) -> Vec<DayCell> {
    let first_dow = weekday_mon0(year, month, 1);
    let cur_days = days_in_month(year, month);
    let (prev_y, prev_m) = if month == 1 {
        (year - 1, 12)
    } else {
        (year, month - 1)
    };
    let (next_y, next_m) = if month == 12 {
        (year + 1, 1)
    } else {
        (year, month + 1)
    };
    let prev_days = days_in_month(prev_y, prev_m);

    let mut cells = Vec::with_capacity(42);
    for i in 0..first_dow {
        let day = prev_days - (first_dow - 1 - i) as u32;
        cells.push(DayCell {
            year: prev_y,
            month: prev_m,
            day,
            in_current_month: false,
        });
    }
    for d in 1..=cur_days {
        cells.push(DayCell {
            year,
            month,
            day: d,
            in_current_month: true,
        });
    }
    let mut next_d = 1u32;
    while cells.len() < 42 {
        cells.push(DayCell {
            year: next_y,
            month: next_m,
            day: next_d,
            in_current_month: false,
        });
        next_d += 1;
    }
    cells
}

impl CalendarState {
    fn scale(&self) -> f32 {
        (self.dpi / 96.0).max(1.0) * self.ui_scale
    }

    fn refresh_today(&mut self) {
        let st = unsafe { GetLocalTime() };
        self.today_year = st.wYear as i32;
        self.today_month = st.wMonth as u32;
        self.today_day = st.wDay as u32;
        self.today_dow = st.wDayOfWeek;
    }

    fn set_month(&mut self, year: i32, month: u32) {
        self.view_year = year;
        self.view_month = month;
        self.cells = build_month_cells(year, month);
    }

    fn show_today_btn(&self) -> bool {
        self.view_year != self.today_year || self.view_month != self.today_month
    }

    fn step_month(&mut self, delta: i32) {
        let min_total = 1900 * 12;
        let max_total = 2999 * 12 + 11;
        let total = (self.view_year * 12 + (self.view_month as i32 - 1) + delta)
            .clamp(min_total, max_total);
        let y = total.div_euclid(12);
        let m = (total.rem_euclid(12) + 1) as u32;
        self.set_month(y, m);
    }

    fn prev_rect(&self) -> D2D_RECT_F {
        D2D_RECT_F {
            left: 16.0,
            top: 84.0,
            right: 46.0,
            bottom: 114.0,
        }
    }

    fn next_rect(&self) -> D2D_RECT_F {
        D2D_RECT_F {
            left: CAL_W - 46.0,
            top: 84.0,
            right: CAL_W - 16.0,
            bottom: 114.0,
        }
    }

    fn today_btn_rect(&self) -> D2D_RECT_F {
        D2D_RECT_F {
            left: CAL_W - 64.0,
            top: 22.0,
            right: CAL_W - 18.0,
            bottom: 46.0,
        }
    }

    fn notif_btn_rect(&self) -> D2D_RECT_F {
        D2D_RECT_F {
            left: CAL_W - 146.0,
            top: CAL_H - 35.0,
            right: CAL_W - 14.0,
            bottom: CAL_H - 9.0,
        }
    }

    fn day_cell_rect(&self, idx: usize) -> D2D_RECT_F {
        let col = idx % 7;
        let row = idx / 7;
        let gx = 16.0;
        let gy = 144.0;
        let cell_w = (CAL_W - 32.0) / 7.0;
        let cell_h = 31.0;
        D2D_RECT_F {
            left: gx + col as f32 * cell_w,
            top: gy + row as f32 * cell_h,
            right: gx + (col + 1) as f32 * cell_w,
            bottom: gy + (row + 1) as f32 * cell_h,
        }
    }

    fn hit_test(&self, dip_x: f32, dip_y: f32) -> Option<CalHit> {
        let in_r = |r: D2D_RECT_F| dip_x >= r.left && dip_x <= r.right && dip_y >= r.top && dip_y <= r.bottom;
        if in_r(self.prev_rect()) {
            return Some(CalHit::PrevMonth);
        }
        if in_r(self.next_rect()) {
            return Some(CalHit::NextMonth);
        }
        if (self.view_year != self.today_year || self.view_month != self.today_month)
            && in_r(self.today_btn_rect())
        {
            return Some(CalHit::TodayBtn);
        }
        if in_r(self.notif_btn_rect()) {
            return Some(CalHit::NotificationsBtn);
        }
        for i in 0..self.cells.len() {
            if in_r(self.day_cell_rect(i)) {
                return Some(CalHit::DayCell(i));
            }
        }
        None
    }

    fn request_paint(&self) {
        unsafe {
            let _ = InvalidateRect(self.hwnd, None, false);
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
                dpiX: self.dpi * self.ui_scale,
                dpiY: self.dpi * self.ui_scale,
                ..Default::default()
            };
            let hwnd_props = D2D1_HWND_RENDER_TARGET_PROPERTIES {
                hwnd: self.hwnd,
                pixelSize: D2D_SIZE_U {
                    width: self.px_w.max(1),
                    height: self.px_h.max(1),
                },
                presentOptions: D2D1_PRESENT_OPTIONS_NONE,
            };
            if let Ok(rt) = self.d2d.CreateHwndRenderTarget(&rt_props, &hwnd_props) {
                rt.SetDpi(self.dpi * self.ui_scale, self.dpi * self.ui_scale);
                rt.SetAntialiasMode(D2D1_ANTIALIAS_MODE_PER_PRIMITIVE);
                rt.SetTextAntialiasMode(D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE);
                self.rt = rt;
                self.request_paint();
            }
        }
    }

    fn paint(&mut self) {
        let dark = self.dark;
        let w = CAL_W;
        let h = CAL_H;

        let pal = palette(self.accent, dark, self.glass_opacity);
        unsafe {
            self.rt.BeginDraw();

            // Match taskbar backdrop & opacity 1:1 (Glass, Acrylic, Mica, Mica Alt, Solid)
            if self.material == BackdropMaterial::Solid {
                self.rt.Clear(Some(&pal.solid_bg));
            } else if backdrop::should_clear_transparent(self.material) {
                self.rt.Clear(Some(&crate::theme::rgba(0.0, 0.0, 0.0, 0.0)));
            } else {
                self.rt.Clear(Some(&pal.glass_tint));
            }

            let fg = pal.fg;
            let muted = pal.muted;
            let dim = out_of_month_day_color(&pal, dark);
            let hover_bg = pal.hover_bg;
            let surface_bg = pal.footer_bg;
            let border_col = pal.border;
            let accent = pal.accent;
            let white = pal.accent_fg;

            let Ok(fg_b) = self.rt.CreateSolidColorBrush(&fg, None) else {
                let _ = self.rt.EndDraw(None, None);
                return;
            };
            let Ok(muted_b) = self.rt.CreateSolidColorBrush(&muted, None) else {
                let _ = self.rt.EndDraw(None, None);
                return;
            };
            let Ok(dim_b) = self.rt.CreateSolidColorBrush(&dim, None) else {
                let _ = self.rt.EndDraw(None, None);
                return;
            };
            let Ok(hover_b) = self.rt.CreateSolidColorBrush(&hover_bg, None) else {
                let _ = self.rt.EndDraw(None, None);
                return;
            };
            let Ok(surface_b) = self.rt.CreateSolidColorBrush(&surface_bg, None) else {
                let _ = self.rt.EndDraw(None, None);
                return;
            };
            let Ok(border_b) = self.rt.CreateSolidColorBrush(&border_col, None) else {
                let _ = self.rt.EndDraw(None, None);
                return;
            };
            let Ok(accent_b) = self.rt.CreateSolidColorBrush(&accent, None) else {
                let _ = self.rt.EndDraw(None, None);
                return;
            };
            let Ok(white_b) = self.rt.CreateSolidColorBrush(&white, None) else {
                let _ = self.rt.EndDraw(None, None);
                return;
            };

            // Crisp 1px specular glass rim
            let outer_rr = D2D1_ROUNDED_RECT {
                rect: D2D_RECT_F {
                    left: 0.5,
                    top: 0.5,
                    right: w - 0.5,
                    bottom: h - 0.5,
                },
                radiusX: 8.0,
                radiusY: 8.0,
            };
            self.rt.DrawRoundedRectangle(&outer_rr, &border_b, 1.0, None);

            // 1. GNOME-style Hero Date Header
            let show_today_btn = self.show_today_btn();
            let hero_right = if show_today_btn { w - 72.0 } else { w - 20.0 };
            let weekday_lbl = weekday_name_es(self.today_dow);
            draw_text(
                &self.rt,
                &self.weekday_big_fmt,
                weekday_lbl,
                D2D_RECT_F {
                    left: 20.0,
                    top: 16.0,
                    right: hero_right,
                    bottom: 34.0,
                },
                &muted_b,
            );
            let full_date = format!(
                "{} de {} de {}",
                self.today_day,
                month_name_es(self.today_month).to_lowercase(),
                self.today_year
            );
            draw_text(
                &self.rt,
                &self.date_big_fmt,
                &full_date,
                D2D_RECT_F {
                    left: 20.0,
                    top: 34.0,
                    right: hero_right,
                    bottom: 62.0,
                },
                &fg_b,
            );

            // "Hoy" pill button when browsing another month
            if show_today_btn {
                let tr = self.today_btn_rect();
                let rr = D2D1_ROUNDED_RECT {
                    rect: tr,
                    radiusX: 12.0,
                    radiusY: 12.0,
                };
                let today_hov = self.hovered == Some(CalHit::TodayBtn);
                self.rt.FillRoundedRectangle(
                    &rr,
                    if today_hov { &accent_b } else { &hover_b },
                );
                draw_text(
                    &self.rt,
                    &self.small_fmt,
                    "Hoy",
                    tr,
                    if today_hov { &white_b } else { &fg_b },
                );
            }

            // Hairline divider
            self.rt.DrawLine(
                D2D_POINT_2F { x: 18.0, y: 74.0 },
                D2D_POINT_2F { x: w - 18.0, y: 74.0 },
                &border_b,
                1.0,
                None,
            );

            // 2. Month Navigation Row (<  Diciembre 2026  >)
            let prev_r = self.prev_rect();
            if self.hovered == Some(CalHit::PrevMonth) {
                let rr = D2D1_ROUNDED_RECT {
                    rect: prev_r,
                    radiusX: 15.0,
                    radiusY: 15.0,
                };
                self.rt.FillRoundedRectangle(&rr, &hover_b);
            }
            draw_text(&self.rt, &self.icon_fmt, "\u{E76B}", prev_r, &fg_b);

            let next_r = self.next_rect();
            if self.hovered == Some(CalHit::NextMonth) {
                let rr = D2D1_ROUNDED_RECT {
                    rect: next_r,
                    radiusX: 15.0,
                    radiusY: 15.0,
                };
                self.rt.FillRoundedRectangle(&rr, &hover_b);
            }
            draw_text(&self.rt, &self.icon_fmt, "\u{E76C}", next_r, &fg_b);

            let month_title = format!("{} {}", month_name_es(self.view_month), self.view_year);
            draw_text(
                &self.rt,
                &self.month_fmt,
                &month_title,
                D2D_RECT_F {
                    left: 52.0,
                    top: 84.0,
                    right: w - 52.0,
                    bottom: 114.0,
                },
                &fg_b,
            );

            // 3. Weekday Header Row (L M X J V S D)
            let dows = ["L", "M", "X", "J", "V", "S", "D"];
            let cell_w = (w - 32.0) / 7.0;
            for (i, d) in dows.iter().enumerate() {
                let r = D2D_RECT_F {
                    left: 16.0 + i as f32 * cell_w,
                    top: 120.0,
                    right: 16.0 + (i + 1) as f32 * cell_w,
                    bottom: 140.0,
                };
                draw_text(&self.rt, &self.dow_fmt, d, r, &muted_b);
            }

            // 4. 6x7 Calendar Days Grid (GNOME circular today highlight)
            for (i, cell) in self.cells.iter().enumerate() {
                let r = self.day_cell_rect(i);
                let cx = (r.left + r.right) * 0.5;
                let cy = (r.top + r.bottom) * 0.5;
                let is_today = cell.year == self.today_year
                    && cell.month == self.today_month
                    && cell.day == self.today_day;
                let is_sel = self.selected == Some((cell.year, cell.month, cell.day));
                let is_hov = self.hovered == Some(CalHit::DayCell(i));

                if is_today {
                    self.rt.FillEllipse(
                        &D2D1_ELLIPSE {
                            point: D2D_POINT_2F { x: cx, y: cy },
                            radiusX: 13.5,
                            radiusY: 13.5,
                        },
                        &accent_b,
                    );
                } else if is_sel {
                    self.rt.FillEllipse(
                        &D2D1_ELLIPSE {
                            point: D2D_POINT_2F { x: cx, y: cy },
                            radiusX: 13.5,
                            radiusY: 13.5,
                        },
                        &hover_b,
                    );
                    self.rt.DrawEllipse(
                        &D2D1_ELLIPSE {
                            point: D2D_POINT_2F { x: cx, y: cy },
                            radiusX: 13.5,
                            radiusY: 13.5,
                        },
                        &accent_b,
                        1.2,
                        None,
                    );
                } else if is_hov {
                    self.rt.FillEllipse(
                        &D2D1_ELLIPSE {
                            point: D2D_POINT_2F { x: cx, y: cy },
                            radiusX: 13.5,
                            radiusY: 13.5,
                        },
                        &hover_b,
                    );
                }

                let text_brush = if is_today {
                    &white_b
                } else if cell.in_current_month {
                    &fg_b
                } else {
                    &dim_b
                };
                let label = format!("{}", cell.day);
                draw_text(&self.rt, &self.day_fmt, &label, r, text_brush);
            }

            // 5. Minimalist GNOME Footer (Week number + Notifications shortcut)
            let footer_y = h - 44.0;
            self.rt.FillRectangle(
                &D2D_RECT_F {
                    left: 0.0,
                    top: footer_y,
                    right: w,
                    bottom: h,
                },
                &surface_b,
            );
            self.rt.DrawLine(
                D2D_POINT_2F { x: 0.0, y: footer_y },
                D2D_POINT_2F { x: w, y: footer_y },
                &border_b,
                1.0,
                None,
            );

            let (wk_y, wk_m, wk_d) = match self.selected {
                Some(sel) if sel.0 == self.view_year && sel.1 == self.view_month => sel,
                _ if self.view_year == self.today_year && self.view_month == self.today_month => {
                    (self.today_year, self.today_month, self.today_day)
                }
                _ => (self.view_year, self.view_month, 1),
            };
            let wk = iso_week_number(wk_y, wk_m, wk_d);
            let wk_lbl = format!("Semana {}", wk);
            draw_text(
                &self.rt,
                &self.weekday_big_fmt,
                &wk_lbl,
                D2D_RECT_F {
                    left: 18.0,
                    top: footer_y + 2.0,
                    right: 140.0,
                    bottom: h - 2.0,
                },
                &muted_b,
            );

            let nr = self.notif_btn_rect();
            let nr_rr = D2D1_ROUNDED_RECT {
                rect: nr,
                radiusX: 7.0,
                radiusY: 7.0,
            };
            self.rt.FillRoundedRectangle(
                &nr_rr,
                if self.hovered == Some(CalHit::NotificationsBtn) {
                    &hover_b
                } else {
                    &surface_b
                },
            );
            self.rt.DrawRoundedRectangle(&nr_rr, &border_b, 1.0, None);
            draw_text(
                &self.rt,
                &self.icon_fmt,
                "\u{EA8F}", // Ringer / Bell
                D2D_RECT_F {
                    left: nr.left + 8.0,
                    top: nr.top,
                    right: nr.left + 26.0,
                    bottom: nr.bottom,
                },
                &muted_b,
            );
            draw_text(
                &self.rt,
                &self.small_fmt,
                "Notificaciones",
                D2D_RECT_F {
                    left: nr.left + 28.0,
                    top: nr.top,
                    right: nr.right - 6.0,
                    bottom: nr.bottom,
                },
                &fg_b,
            );

            if let Some(fb) = self.focus_btn {
                let target = match fb {
                    0 => Some((self.prev_rect(), 15.0)),
                    1 if show_today_btn => Some((self.today_btn_rect(), 12.0)),
                    2 => Some((self.next_rect(), 15.0)),
                    3 => Some((self.notif_btn_rect(), 8.0)),
                    _ => None,
                };
                if let Some((fr, rad)) = target {
                    let focus_r = D2D1_ROUNDED_RECT {
                        rect: D2D_RECT_F {
                            left: (fr.left - 1.5).max(1.5),
                            top: (fr.top - 1.5).max(1.5),
                            right: (fr.right + 1.5).min(w - 1.5),
                            bottom: (fr.bottom + 1.5).min(h - 1.5),
                        },
                        radiusX: rad,
                        radiusY: rad,
                    };
                    self.rt.DrawRoundedRectangle(&focus_r, &accent_b, 2.0, None);
                }
            }

            let res = self.rt.EndDraw(None, None);
            if crate::theme::is_recreate_target(&res) {
                self.recreate_target();
            }
        }
    }
}

unsafe fn draw_text(
    rt: &ID2D1HwndRenderTarget,
    fmt: &IDWriteTextFormat,
    text: &str,
    rect: D2D_RECT_F,
    brush: &ID2D1SolidColorBrush,
) {
    let wide: Vec<u16> = text.encode_utf16().collect();
    rt.DrawText(
        &wide,
        fmt,
        &rect,
        brush,
        D2D1_DRAW_TEXT_OPTIONS_CLIP | D2D1_DRAW_TEXT_OPTIONS_NONE,
        DWRITE_MEASURING_MODE_NATURAL,
    );
}

fn loword(val: usize) -> i16 {
    (val & 0xFFFF) as i16
}

fn hiword(val: usize) -> i16 {
    ((val >> 16) & 0xFFFF) as i16
}

fn point_in_rect(rc: RECT, pt: POINT) -> bool {
    pt.x >= rc.left && pt.x < rc.right && pt.y >= rc.top && pt.y < rc.bottom
}

fn is_dismiss_mouse_message(msg: u32) -> bool {
    matches!(
        msg,
        WM_LBUTTONDOWN | WM_RBUTTONDOWN | WM_MBUTTONDOWN | WM_XBUTTONDOWN
    )
}

unsafe fn window_class_is(hwnd: HWND, expected: &str) -> bool {
    if hwnd.is_invalid() {
        return false;
    }
    let mut buf = [0u16; 64];
    let len = GetClassNameW(hwnd, &mut buf);
    if len <= 0 {
        return false;
    }
    let actual = &buf[..len as usize];
    let mut expected_iter = expected.encode_utf16();
    let mut i = 0;
    for ch in expected_iter.by_ref() {
        if actual.get(i) != Some(&ch) {
            return false;
        }
        i += 1;
    }
    i == actual.len()
}

unsafe fn ensure_mouse_hook(hwnd: HWND) {
    CAL_HOOK_HWND.store(hwnd.0 as isize, Ordering::Release);
    if CAL_MOUSE_HOOK.load(Ordering::Acquire) == 0 {
        if let Ok(hook) = SetWindowsHookExW(WH_MOUSE_LL, Some(cal_mouse_hook_proc), None, 0) {
            CAL_MOUSE_HOOK.store(hook.0 as isize, Ordering::Release);
        }
    }
}

unsafe fn release_mouse_hook() {
    CAL_HOOK_HWND.store(0, Ordering::Release);
    let raw = CAL_MOUSE_HOOK.swap(0, Ordering::AcqRel);
    if raw != 0 {
        let _ = UnhookWindowsHookEx(HHOOK(raw as *mut core::ffi::c_void));
    }
}

unsafe extern "system" fn cal_mouse_hook_proc(
    code: i32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if code >= 0 && lparam.0 != 0 && is_dismiss_mouse_message(wparam.0 as u32) {
        let info = &*(lparam.0 as *const MSLLHOOKSTRUCT);
        let cal_raw = CAL_HOOK_HWND.load(Ordering::Acquire);
        if cal_raw != 0 {
            let cal_hwnd = HWND(cal_raw as *mut core::ffi::c_void);
            let mut rc = RECT::default();
            if GetWindowRect(cal_hwnd, &mut rc).is_ok() && !point_in_rect(rc, info.pt) {
                let hit = WindowFromPoint(info.pt);
                // Clicks on the calendar itself or on the TinyBar bar are handled by
                // those windows' own message handlers (e.g. clock toggle, other icons).
                let handled_elsewhere = hit == cal_hwnd
                    || window_class_is(hit, BAR_WINDOW_CLASS)
                    || window_class_is(hit, CAL_WINDOW_CLASS);
                if !handled_elsewhere {
                    let _ = PostMessageW(cal_hwnd, WM_CAL_DISMISS, WPARAM(0), LPARAM(0));
                }
            }
        }
    }
    CallNextHookEx(None, code, wparam, lparam)
}

unsafe fn hide_calendar_window(hwnd: HWND) {
    let _ = KillTimer(hwnd, TIMER_CAL_ANIM);
    release_mouse_hook();
    let _ = ShowWindow(hwnd, SW_HIDE);
    CAL_STATE.with(|cell| {
        if let Ok(mut b) = cell.try_borrow_mut() {
            if let Some(st) = b.as_mut() {
                st.hovered = None;
                st.pressed = None;
                st.focus_btn = None;
                st.tracking_mouse = false;
                st.wheel_accum = 0;
                let _ = st.rt.Resize(&D2D_SIZE_U {
                    width: 1,
                    height: 1,
                });
            }
        }
    });
}

unsafe extern "system" fn cal_wndproc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_ERASEBKGND => return LRESULT(1),
        WM_NCACTIVATE => return LRESULT(1),
        WM_PAINT => {
            CAL_STATE.with(|cell| {
                if let Ok(mut b) = cell.try_borrow_mut() {
                    if let Some(st) = b.as_mut() {
                        st.paint();
                    }
                }
            });
            let _ = ValidateRect(hwnd, None);
            return LRESULT(0);
        }
        WM_CAL_DISMISS => {
            hide_calendar_window(hwnd);
            return LRESULT(0);
        }
        WM_DPICHANGED => {
            let new_dpi = ((wparam.0 & 0xFFFF) as f32).max(96.0);
            let suggested = if lparam.0 != 0 {
                Some(*(lparam.0 as *const windows::Win32::Foundation::RECT))
            } else {
                None
            };
            let mut pos_cmd: Option<(i32, i32, i32, i32)> = None;
            CAL_STATE.with(|cell| {
                if let Ok(mut b) = cell.try_borrow_mut() {
                    if let Some(st) = b.as_mut() {
                        st.dpi = new_dpi;
                        let sc = st.scale();
                        let px_w = (CAL_W * sc).round().max(1.0) as i32;
                        let px_h = (CAL_H * sc).round().max(1.0) as i32;
                        st.px_w = px_w as u32;
                        st.px_h = px_h as u32;
                        st.rt.SetDpi(new_dpi * st.ui_scale, new_dpi * st.ui_scale);
                        let _ = st.rt.Resize(&D2D_SIZE_U {
                            width: st.px_w,
                            height: st.px_h,
                        });
                        if let Some(rc) = suggested {
                            st.target_x = rc.left;
                            st.target_y = rc.top;
                        }
                        pos_cmd = Some((st.target_x, st.target_y, px_w, px_h));
                    }
                }
            });
            if let Some((x, y, w, h)) = pos_cmd {
                let _ = SetWindowPos(hwnd, HWND_TOPMOST, x, y, w, h, SWP_NOACTIVATE);
                let _ = InvalidateRect(hwnd, None, false);
            }
            return LRESULT(0);
        }
        WM_TIMER => {
            if wparam.0 == TIMER_CAL_ANIM {
                let move_cmd = CAL_STATE.with(|cell| {
                    if let Ok(b) = cell.try_borrow() {
                        if let Some(st) = b.as_ref() {
                            let t =
                                (st.anim_start.elapsed().as_secs_f32() / 0.135).clamp(0.0, 1.0);
                            let eased = 1.0 - (1.0 - t).powi(3);
                            let cur_y =
                                st.target_y + ((1.0 - eased) * st.slide_px as f32).round() as i32;
                            return Some((st.target_x, cur_y, t >= 1.0));
                        }
                    }
                    None
                });
                if let Some((x, cur_y, done)) = move_cmd {
                    let _ = SetWindowPos(
                        hwnd,
                        HWND_TOPMOST,
                        x,
                        cur_y,
                        0,
                        0,
                        SWP_NOSIZE | SWP_NOACTIVATE,
                    );
                    if done {
                        let _ = KillTimer(hwnd, TIMER_CAL_ANIM);
                    }
                }
            }
            return LRESULT(0);
        }
        WM_KEYDOWN => {
            let vk = wparam.0 as u16;
            if vk == VK_ESCAPE.0 {
                hide_calendar_window(hwnd);
                return LRESULT(0);
            } else if vk == VK_TAB.0 {
                let shift_down = (GetAsyncKeyState(VK_SHIFT.0 as i32) as u16 & 0x8000) != 0;
                CAL_STATE.with(|cell| {
                    if let Ok(mut b) = cell.try_borrow_mut() {
                        if let Some(st) = b.as_mut() {
                            let order: &[u8] = if st.show_today_btn() {
                                &[1, 0, 2, 3]
                            } else {
                                &[0, 2, 3]
                            };
                            let next = match st.focus_btn.and_then(|cur| order.iter().position(|&x| x == cur)) {
                                None => if shift_down { order[order.len() - 1] } else { order[0] },
                                Some(pos) if shift_down => {
                                    order[if pos == 0 { order.len() - 1 } else { pos - 1 }]
                                }
                                Some(pos) => order[(pos + 1) % order.len()],
                            };
                            st.focus_btn = Some(next);
                            st.request_paint();
                        }
                    }
                });
                return LRESULT(0);
            } else if vk == VK_LEFT.0 || vk == VK_RIGHT.0 || vk == VK_UP.0 || vk == VK_DOWN.0 {
                let delta = if vk == VK_LEFT.0 || vk == VK_UP.0 { -1 } else { 1 };
                CAL_STATE.with(|cell| {
                    if let Ok(mut b) = cell.try_borrow_mut() {
                        if let Some(st) = b.as_mut() {
                            st.step_month(delta);
                            st.request_paint();
                        }
                    }
                });
                return LRESULT(0);
            } else if vk == VK_RETURN.0 || vk == VK_SPACE.0 {
                let mut open_notifs = false;
                CAL_STATE.with(|cell| {
                    if let Ok(mut b) = cell.try_borrow_mut() {
                        if let Some(st) = b.as_mut() {
                            match st.focus_btn {
                                Some(0) => {
                                    st.step_month(-1);
                                    st.request_paint();
                                }
                                Some(1) if st.show_today_btn() => {
                                    st.refresh_today();
                                    let (ty, tm) = (st.today_year, st.today_month);
                                    st.set_month(ty, tm);
                                    st.selected = None;
                                    st.focus_btn = Some(0);
                                    st.request_paint();
                                }
                                Some(2) => {
                                    st.step_month(1);
                                    st.request_paint();
                                }
                                Some(3) => open_notifs = true,
                                _ => {}
                            }
                        }
                    }
                });
                if open_notifs {
                    hide_calendar_window(hwnd);
                    open_calendar_center();
                }
                return LRESULT(0);
            } else if vk == 0x24 || vk == 0x54 {
                // Home or 'T' jumps back to Today (matching "Hoy" button)
                CAL_STATE.with(|cell| {
                    if let Ok(mut b) = cell.try_borrow_mut() {
                        if let Some(st) = b.as_mut() {
                            st.refresh_today();
                            let (ty, tm) = (st.today_year, st.today_month);
                            st.set_month(ty, tm);
                            st.selected = None;
                            st.request_paint();
                        }
                    }
                });
                return LRESULT(0);
            }
        }
        WM_MOUSEWHEEL => {
            let delta = hiword(wparam.0) as i32;
            if delta != 0 {
                CAL_STATE.with(|cell| {
                    if let Ok(mut b) = cell.try_borrow_mut() {
                        if let Some(st) = b.as_mut() {
                            // Accumulate Precision Touchpad / smooth wheel deltas to WHEEL_DELTA (120)
                            st.wheel_accum = st.wheel_accum.saturating_add(delta);
                            let steps = -(st.wheel_accum / 120);
                            if steps != 0 {
                                st.wheel_accum %= 120;
                                st.step_month(steps);
                                st.request_paint();
                            }
                        }
                    }
                });
            }
            return LRESULT(0);
        }
        WM_MOUSEMOVE => {
            let px = loword(lparam.0 as usize) as f32;
            let py = hiword(lparam.0 as usize) as f32;
            CAL_STATE.with(|cell| {
                if let Ok(mut b) = cell.try_borrow_mut() {
                    if let Some(st) = b.as_mut() {
                        if !st.tracking_mouse {
                            let mut tme = TRACKMOUSEEVENT {
                                cbSize: size_of::<TRACKMOUSEEVENT>() as u32,
                                dwFlags: TME_LEAVE,
                                hwndTrack: hwnd,
                                dwHoverTime: 0,
                            };
                            let _ = TrackMouseEvent(&mut tme);
                            st.tracking_mouse = true;
                        }
                        let sc = st.scale();
                        let next = st.hit_test(px / sc, py / sc);
                        if next != st.hovered {
                            st.hovered = next;
                            st.request_paint();
                        }
                    }
                }
            });
            return LRESULT(0);
        }
        WM_MOUSELEAVE => {
            CAL_STATE.with(|cell| {
                if let Ok(mut b) = cell.try_borrow_mut() {
                    if let Some(st) = b.as_mut() {
                        st.tracking_mouse = false;
                        if st.hovered.is_some() {
                            st.hovered = None;
                            st.request_paint();
                        }
                    }
                }
            });
            return LRESULT(0);
        }
        WM_LBUTTONDOWN => {
            let px = loword(lparam.0 as usize) as f32;
            let py = hiword(lparam.0 as usize) as f32;
            CAL_STATE.with(|cell| {
                if let Ok(mut b) = cell.try_borrow_mut() {
                    if let Some(st) = b.as_mut() {
                        let sc = st.scale();
                        st.focus_btn = None;
                        st.pressed = st.hit_test(px / sc, py / sc);
                    }
                }
            });
            return LRESULT(0);
        }
        WM_LBUTTONUP => {
            let px = loword(lparam.0 as usize) as f32;
            let py = hiword(lparam.0 as usize) as f32;
            let mut open_notifs = false;
            CAL_STATE.with(|cell| {
                if let Ok(mut b) = cell.try_borrow_mut() {
                    if let Some(st) = b.as_mut() {
                        let sc = st.scale();
                        let pressed = st.pressed.take();
                        let released = st.hit_test(px / sc, py / sc);
                        if pressed != released {
                            return;
                        }
                        match released {
                            Some(CalHit::PrevMonth) => {
                                st.step_month(-1);
                                st.request_paint();
                            }
                            Some(CalHit::NextMonth) => {
                                st.step_month(1);
                                st.request_paint();
                            }
                            Some(CalHit::TodayBtn) => {
                                st.refresh_today();
                                let (y, m) = (st.today_year, st.today_month);
                                st.set_month(y, m);
                                st.selected = None;
                                st.request_paint();
                            }
                            Some(CalHit::DayCell(i)) => {
                                if let Some(c) = st.cells.get(i).copied() {
                                    st.selected = Some((c.year, c.month, c.day));
                                    if !c.in_current_month {
                                        st.set_month(c.year, c.month);
                                    }
                                    st.request_paint();
                                }
                            }
                            Some(CalHit::NotificationsBtn) => {
                                open_notifs = true;
                            }
                            None => {}
                        }
                    }
                }
            });
            if open_notifs {
                hide_calendar_window(hwnd);
                open_calendar_center();
            }
            return LRESULT(0);
        }
        _ => {}
    }
    DefWindowProcW(hwnd, msg, wparam, lparam)
}

fn ensure_init(
    material: BackdropMaterial,
    accent: AccentPreset,
    glass_opacity: u8,
    dark: bool,
) {
    if CAL_STATE.with(|c| c.borrow().is_some()) {
        return;
    }
    unsafe {
        let hinstance = GetModuleHandleW(None).unwrap_or_default();
        let class_name = w!("TinyCalendarClass");
        let wc = WNDCLASSEXW {
            cbSize: size_of::<WNDCLASSEXW>() as u32,
            style: CS_HREDRAW | CS_VREDRAW,
            lpfnWndProc: Some(cal_wndproc),
            hInstance: hinstance.into(),
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            lpszClassName: class_name,
            ..Default::default()
        };
        RegisterClassExW(&wc);

        let Ok(hwnd) = CreateWindowExW(
            WS_EX_TOOLWINDOW | WS_EX_TOPMOST,
            class_name,
            w!("TinyCalendar"),
            WS_POPUP,
            0,
            0,
            CAL_W as i32,
            CAL_H as i32,
            None,
            None,
            hinstance,
            None,
        ) else {
            return;
        };

        let dpi = (GetDpiForWindow(hwnd) as f32).max(96.0);
        let scale = dpi / 96.0;
        let px_w = (CAL_W * scale).round() as u32;
        let px_h = (CAL_H * scale).round() as u32;

        backdrop::apply_backdrop(hwnd, material, BarMode::Floating, dark, glass_opacity);

        let Ok(d2d): windows::core::Result<ID2D1Factory> =
            D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None)
        else {
            let _ = DestroyWindow(hwnd);
            return;
        };
        let Ok(dwrite): windows::core::Result<IDWriteFactory> =
            DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)
        else {
            let _ = DestroyWindow(hwnd);
            return;
        };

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
                width: px_w,
                height: px_h,
            },
            presentOptions: D2D1_PRESENT_OPTIONS_NONE,
        };
        let Ok(rt) = d2d.CreateHwndRenderTarget(&rt_props, &hwnd_props) else {
            let _ = DestroyWindow(hwnd);
            return;
        };
        rt.SetDpi(dpi, dpi);
        rt.SetAntialiasMode(D2D1_ANTIALIAS_MODE_PER_PRIMITIVE);
        rt.SetTextAntialiasMode(D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE);

        let make_fmt = |family, weight, size, align| -> Option<IDWriteTextFormat> {
            let f = dwrite
                .CreateTextFormat(
                    family,
                    None,
                    weight,
                    DWRITE_FONT_STYLE_NORMAL,
                    DWRITE_FONT_STRETCH_NORMAL,
                    size,
                    w!(""),
                )
                .ok()?;
            let _ = f.SetTextAlignment(align);
            let _ = f.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER);
            let _ = f.SetWordWrapping(DWRITE_WORD_WRAPPING_NO_WRAP);
            crate::theme::apply_ellipsis_trimming(&dwrite, &f);
            Some(f)
        };

        let (
            Some(weekday_big_fmt),
            Some(date_big_fmt),
            Some(month_fmt),
            Some(dow_fmt),
            Some(day_fmt),
            Some(small_fmt),
            Some(icon_fmt),
        ) = (
            make_fmt(
                w!("Segoe UI Variable Text"),
                DWRITE_FONT_WEIGHT_MEDIUM,
                12.0,
                DWRITE_TEXT_ALIGNMENT_LEADING,
            ),
            make_fmt(
                w!("Segoe UI Variable Display"),
                DWRITE_FONT_WEIGHT_SEMI_BOLD,
                18.5,
                DWRITE_TEXT_ALIGNMENT_LEADING,
            ),
            make_fmt(
                w!("Segoe UI Variable Text"),
                DWRITE_FONT_WEIGHT_SEMI_BOLD,
                13.5,
                DWRITE_TEXT_ALIGNMENT_CENTER,
            ),
            make_fmt(
                w!("Segoe UI Variable Text"),
                DWRITE_FONT_WEIGHT_SEMI_BOLD,
                11.0,
                DWRITE_TEXT_ALIGNMENT_CENTER,
            ),
            make_fmt(
                w!("Segoe UI Variable Text"),
                DWRITE_FONT_WEIGHT_NORMAL,
                12.5,
                DWRITE_TEXT_ALIGNMENT_CENTER,
            ),
            make_fmt(
                w!("Segoe UI Variable Text"),
                DWRITE_FONT_WEIGHT_MEDIUM,
                11.5,
                DWRITE_TEXT_ALIGNMENT_CENTER,
            ),
            make_fmt(
                w!("Segoe Fluent Icons"),
                DWRITE_FONT_WEIGHT_NORMAL,
                12.5,
                DWRITE_TEXT_ALIGNMENT_CENTER,
            ),
        )
        else {
            let _ = DestroyWindow(hwnd);
            return;
        };

        let st = GetLocalTime();
        let y = st.wYear as i32;
        let m = st.wMonth as u32;
        let cells = build_month_cells(y, m);

        CAL_STATE.with(|cell| {
            *cell.borrow_mut() = Some(CalendarState {
                hwnd,
                dpi,
                ui_scale: 1.0,
                material,
                accent,
                glass_opacity,
                dark,
                d2d,
                _dwrite: dwrite,
                rt,
                px_w,
                px_h,
                weekday_big_fmt,
                date_big_fmt,
                month_fmt,
                dow_fmt,
                day_fmt,
                small_fmt,
                icon_fmt,
                view_year: y,
                view_month: m,
                today_year: y,
                today_month: m,
                today_day: st.wDay as u32,
                today_dow: st.wDayOfWeek,
                selected: None,
                cells,
                hovered: None,
                pressed: None,
                focus_btn: None,
                tracking_mouse: false,
                wheel_accum: 0,
                target_x: 0,
                target_y: 0,
                slide_px: 12,
                anim_start: Instant::now(),
            });
        });
    }
}

pub fn hide() {
    let mut hide_hwnd: Option<HWND> = None;
    CAL_STATE.with(|cell| {
        if let Ok(mut b) = cell.try_borrow_mut() {
            if let Some(st) = b.as_mut() {
                unsafe {
                    let _ = KillTimer(st.hwnd, TIMER_CAL_ANIM);
                    if IsWindowVisible(st.hwnd).as_bool() {
                        hide_hwnd = Some(st.hwnd);
                    }
                }
            }
        }
    });
    if let Some(h) = hide_hwnd {
        unsafe {
            hide_calendar_window(h);
        }
    }
}

/// Refreshes the highlighted "today" date when midnight passes while Calendar is open.
pub fn sync_date_if_open() {
    CAL_STATE.with(|cell| {
        if let Ok(mut b) = cell.try_borrow_mut() {
            if let Some(st) = b.as_mut() {
                if !unsafe { IsWindowVisible(st.hwnd).as_bool() } {
                    return;
                }
                let prev = (st.today_year, st.today_month, st.today_day);
                st.refresh_today();
                if (st.today_year, st.today_month, st.today_day) != prev {
                    st.request_paint();
                }
            }
        }
    });
}

pub fn is_open() -> bool {
    CAL_STATE.with(|cell| {
        if let Ok(b) = cell.try_borrow() {
            if let Some(st) = b.as_ref() {
                return unsafe { IsWindowVisible(st.hwnd).as_bool() };
            }
        }
        false
    })
}

pub fn sync_theme(
    material: BackdropMaterial,
    accent: AccentPreset,
    glass_opacity: u8,
    dark: bool,
) {
    CAL_STATE.with(|cell| {
        if let Ok(mut b) = cell.try_borrow_mut() {
            if let Some(st) = b.as_mut() {
                st.material = material;
                st.accent = accent;
                st.glass_opacity = glass_opacity;
                st.dark = dark;
                unsafe {
                    if IsWindowVisible(st.hwnd).as_bool() {
                        backdrop::apply_backdrop(
                            st.hwnd,
                            material,
                            BarMode::Floating,
                            dark,
                            glass_opacity,
                        );
                        st.request_paint();
                    }
                }
            }
        }
    });
}

pub fn toggle(
    anchor_x: i32,
    bar_top_y: i32,
    bar_height_dip: i32,
    material: BackdropMaterial,
    accent: AccentPreset,
    glass_opacity: u8,
    dark: bool,
) {
    ensure_init(material, accent, glass_opacity, dark);

    let mut hide_hwnd: Option<HWND> = None;
    let show_params: Option<(HWND, i32, i32, i32, i32)> = CAL_STATE.with(|cell| {
        let Ok(mut b) = cell.try_borrow_mut() else {
            return None;
        };
        let st = b.as_mut()?;
        unsafe {
            if IsWindowVisible(st.hwnd).as_bool() {
                let _ = KillTimer(st.hwnd, TIMER_CAL_ANIM);
                hide_hwnd = Some(st.hwnd);
                return None;
            }

            st.refresh_today();
            let (ty, tm) = (st.today_year, st.today_month);
            st.set_month(ty, tm);
            st.selected = None;
            st.hovered = None;
            st.pressed = None;
            st.focus_btn = None;
            st.tracking_mouse = false;
            st.wheel_accum = 0;
            st.material = material;
            st.accent = accent;
            st.glass_opacity = glass_opacity;
            st.dark = dark;

            let dpi = taskbar_native::monitor_dpi_at(anchor_x, bar_top_y);
            let ui_scale = (bar_height_dip as f32 / 40.0).clamp(0.80, 1.12);
            let scale = (dpi / 96.0) * ui_scale;
            let px_w = (CAL_W * scale).round() as i32;
            let px_h = (CAL_H * scale).round() as i32;
            st.dpi = dpi;
            st.ui_scale = ui_scale;
            st.px_w = px_w.max(1) as u32;
            st.px_h = px_h.max(1) as u32;
            st.rt.SetDpi(dpi * ui_scale, dpi * ui_scale);
            let _ = st.rt.Resize(&D2D_SIZE_U {
                width: px_w as u32,
                height: px_h as u32,
            });
            backdrop::apply_backdrop(st.hwnd, material, BarMode::Floating, dark, glass_opacity);

            let mon = taskbar_native::monitor_rect_at(anchor_x, bar_top_y);
            let gap = (10.0 * scale).round() as i32;
            let anim_on = crate::system_info::animations_enabled();
            let slide_px = if anim_on {
                (12.0 * scale).round() as i32
            } else {
                0
            };
            let x = (anchor_x - px_w / 2)
                .clamp(mon.left + 10, (mon.right - px_w - 10).max(mon.left + 10));
            let y = (bar_top_y - px_h - gap)
                .clamp(mon.top + 10, (mon.bottom - px_h - 10).max(mon.top + 10));

            st.target_x = x;
            st.target_y = y;
            st.slide_px = slide_px;
            st.anim_start = Instant::now();

            Some((st.hwnd, x, y + slide_px, px_w, px_h))
        }
    });

    if let Some(h) = hide_hwnd {
        unsafe {
            hide_calendar_window(h);
        }
        return;
    }

    if let Some((hwnd, x, y, px_w, px_h)) = show_params {
        unsafe {
            let _ = SetWindowPos(hwnd, HWND_TOPMOST, x, y, px_w, px_h, SWP_SHOWWINDOW);
            let _ = ShowWindow(hwnd, SW_SHOW);
            taskbar_native::activate_popup(hwnd);
            ensure_mouse_hook(hwnd);
            if crate::system_info::animations_enabled() {
                SetTimer(hwnd, TIMER_CAL_ANIM, 16, None);
            }
            let _ = InvalidateRect(hwnd, None, false);
        }
    }
}

fn out_of_month_day_color(pal: &crate::theme::ThemePalette, dark: bool) -> D2D1_COLOR_F {
    if crate::system_info::is_high_contrast() {
        return pal.dim;
    }
    let alpha = if dark { 0.58 } else { 0.62 };
    crate::theme::rgba(pal.fg.r, pal.fg.g, pal.fg.b, alpha)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn blend_over(fg: D2D1_COLOR_F, bg: D2D1_COLOR_F) -> D2D1_COLOR_F {
        let a = fg.a.clamp(0.0, 1.0);
        crate::theme::rgba(
            fg.r * a + bg.r * (1.0 - a),
            fg.g * a + bg.g * (1.0 - a),
            fg.b * a + bg.b * (1.0 - a),
            1.0,
        )
    }

    #[test]
    fn test_iso_week_boundaries() {
        // 2021-01-01 is Friday -> ISO week 53 of 2020
        assert_eq!(iso_week_number(2021, 1, 1), 53);
        assert_eq!(iso_week_number(2020, 12, 31), 53);
        assert_eq!(iso_week_number(2021, 1, 4), 1);
        assert_eq!(iso_week_number(2024, 1, 1), 1);
        assert_eq!(iso_week_number(2026, 12, 17), 51);
        assert_eq!(iso_week_number(2026, 12, 31), 53);
    }

    #[test]
    fn test_leap_years_and_days() {
        assert!(is_leap_year(2024));
        assert!(!is_leap_year(2026));
        assert!(!is_leap_year(1900));
        assert!(is_leap_year(2000));
        assert_eq!(days_in_month(2024, 2), 29);
        assert_eq!(days_in_month(2026, 2), 28);
        // 2026-12-17 is Thursday (Mon=0 -> 3)
        assert_eq!(weekday_mon0(2026, 12, 17), 3);
    }

    #[test]
    fn test_calendar_click_outside_classification() {
        let rc = RECT {
            left: 1500,
            top: 529,
            right: 1910,
            bottom: 1006,
        };
        // Inside (including top-left edge, excluding bottom-right edge)
        assert!(point_in_rect(rc, POINT { x: 1500, y: 529 }));
        assert!(point_in_rect(rc, POINT { x: 1909, y: 1005 }));
        assert!(!point_in_rect(rc, POINT { x: 1910, y: 1005 }));
        assert!(!point_in_rect(rc, POINT { x: 1909, y: 1006 }));
        // Outside on bar / desktop
        assert!(!point_in_rect(rc, POINT { x: 1850, y: 1045 }));
        assert!(!point_in_rect(rc, POINT { x: 100, y: 100 }));

        assert!(is_dismiss_mouse_message(WM_LBUTTONDOWN));
        assert!(is_dismiss_mouse_message(WM_RBUTTONDOWN));
        assert!(!is_dismiss_mouse_message(WM_LBUTTONUP));
        assert!(!is_dismiss_mouse_message(WM_MOUSEMOVE));
    }

    #[test]
    fn test_out_of_month_day_contrast() {
        for dark in [true, false] {
            let pal = palette(AccentPreset::Emerald, dark, 100);
            let col = out_of_month_day_color(&pal, dark);
            let rendered = blend_over(col, pal.solid_bg);
            let ratio = crate::theme::contrast_ratio(rendered, pal.solid_bg);
            let fg_ratio = crate::theme::contrast_ratio(pal.fg, pal.solid_bg);
            assert!(
                ratio >= 4.5,
                "dark={dark}: out-of-month day contrast {ratio:.2} < 4.5"
            );
            assert!(
                ratio < fg_ratio,
                "dark={dark}: out-of-month day should stay softer than current-month days"
            );
        }
    }
}
