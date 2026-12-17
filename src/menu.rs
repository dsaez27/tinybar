use windows::core::PCWSTR;
use windows::Win32::Foundation::{HWND, POINT};
use windows::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CreatePopupMenu, DestroyMenu, GetCursorPos, SetForegroundWindow, TrackPopupMenu,
    MF_CHECKED, MF_POPUP, MF_SEPARATOR, MF_STRING, TPM_BOTTOMALIGN, TPM_LEFTALIGN, TPM_NONOTIFY,
    TPM_RETURNCMD,
};

use crate::config::{BackdropMaterial, BarMode, Config};
use crate::windows_track::AppItem;

pub enum MenuAction {
    None,
    SetMaterial(BackdropMaterial),
    SetMode(BarMode),
    SetHeight(i32),
    ToggleCompactWidth,
    ToggleAutoHide,
    ToggleModule(&'static str),
    PinOrUnpinApp(usize),
    CloseApp(usize),
    OpenSettings,
    OpenConfig,
    Quit,
}

const ID_MAT_ACRYLIC: usize = 101;
const ID_MAT_MICA: usize = 102;
const ID_MAT_MICA_ALT: usize = 103;
const ID_MAT_SOLID: usize = 104;

const ID_MODE_FLOATING: usize = 201;
const ID_MODE_EDGE: usize = 202;
const ID_TOGGLE_COMPACT: usize = 203;
const ID_TOGGLE_AUTOHIDE: usize = 204;

const ID_H_32: usize = 301;
const ID_H_36: usize = 302;
const ID_H_42: usize = 303;

const ID_MOD_START: usize = 401;
const ID_MOD_APPS: usize = 402;
const ID_MOD_TRAY: usize = 403;
const ID_MOD_VOL: usize = 404;
const ID_MOD_NET: usize = 405;
const ID_MOD_BAT: usize = 406;
const ID_MOD_CLOCK: usize = 407;
const ID_MOD_DESKTOP: usize = 408;

const ID_APP_PIN: usize = 501;
const ID_APP_CLOSE: usize = 502;

const ID_OPEN_SETTINGS: usize = 900;
const ID_OPEN_CONFIG: usize = 901;
const ID_QUIT: usize = 999;

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

pub fn show_context_menu(
    hwnd: HWND,
    cfg: &Config,
    app_target: Option<(usize, &AppItem)>,
) -> MenuAction {
    unsafe {
        let Ok(root) = CreatePopupMenu() else {
            return MenuAction::None;
        };

        // App-specific actions when right-clicking an app icon
        if let Some((_, app)) = app_target {
            let pin_label = if app.is_pinned {
                "Desfijar de TinyBar"
            } else {
                "Fijar en TinyBar"
            };
            let w_pin = wide(pin_label);
            let _ = AppendMenuW(root, MF_STRING, ID_APP_PIN, PCWSTR(w_pin.as_ptr()));

            if app.hwnd.is_some() {
                let w_close = wide("Cerrar ventana");
                let _ = AppendMenuW(root, MF_STRING, ID_APP_CLOSE, PCWSTR(w_close.as_ptr()));
            }
            let _ = AppendMenuW(root, MF_SEPARATOR, 0, PCWSTR::null());
        }

        // Material submenu
        if let Ok(mat_menu) = CreatePopupMenu() {
            for (id, mat) in [
                (ID_MAT_ACRYLIC, BackdropMaterial::Acrylic),
                (ID_MAT_MICA, BackdropMaterial::Mica),
                (ID_MAT_MICA_ALT, BackdropMaterial::MicaAlt),
                (ID_MAT_SOLID, BackdropMaterial::Solid),
            ] {
                let flags = if cfg.material == mat {
                    MF_STRING | MF_CHECKED
                } else {
                    MF_STRING
                };
                let w = wide(mat.label());
                let _ = AppendMenuW(mat_menu, flags, id, PCWSTR(w.as_ptr()));
            }
            let w_mat = wide("Material");
            let _ = AppendMenuW(root, MF_POPUP, mat_menu.0 as usize, PCWSTR(w_mat.as_ptr()));
        }

        // Mode & Size submenu
        if let Ok(mode_menu) = CreatePopupMenu() {
            let w_flt = wide("Flotante (bordes redondeados)");
            let _ = AppendMenuW(
                mode_menu,
                if cfg.mode == BarMode::Floating {
                    MF_STRING | MF_CHECKED
                } else {
                    MF_STRING
                },
                ID_MODE_FLOATING,
                PCWSTR(w_flt.as_ptr()),
            );
            let w_edge = wide("Pegada al borde");
            let _ = AppendMenuW(
                mode_menu,
                if cfg.mode == BarMode::Edge {
                    MF_STRING | MF_CHECKED
                } else {
                    MF_STRING
                },
                ID_MODE_EDGE,
                PCWSTR(w_edge.as_ptr()),
            );
            let _ = AppendMenuW(mode_menu, MF_SEPARATOR, 0, PCWSTR::null());
            let w_compact = wide("Ancho corto (ajustado al contenido)");
            let _ = AppendMenuW(
                mode_menu,
                if cfg.compact_width {
                    MF_STRING | MF_CHECKED
                } else {
                    MF_STRING
                },
                ID_TOGGLE_COMPACT,
                PCWSTR(w_compact.as_ptr()),
            );
            let w_auto = wide("Ocultar automáticamente (pantalla completa detrás)");
            let _ = AppendMenuW(
                mode_menu,
                if cfg.auto_hide {
                    MF_STRING | MF_CHECKED
                } else {
                    MF_STRING
                },
                ID_TOGGLE_AUTOHIDE,
                PCWSTR(w_auto.as_ptr()),
            );
            let _ = AppendMenuW(mode_menu, MF_SEPARATOR, 0, PCWSTR::null());

            for (id, h, label) in [
                (ID_H_32, 36, "Altura: Compacta (36px)"),
                (ID_H_36, 40, "Altura: Equilibrada (40px)"),
                (ID_H_42, 44, "Altura: Cómoda (44px)"),
            ] {
                let w = wide(label);
                let _ = AppendMenuW(
                    mode_menu,
                    if cfg.height == h {
                        MF_STRING | MF_CHECKED
                    } else {
                        MF_STRING
                    },
                    id,
                    PCWSTR(w.as_ptr()),
                );
            }

            let w_pos = wide("Forma y tamaño");
            let _ = AppendMenuW(root, MF_POPUP, mode_menu.0 as usize, PCWSTR(w_pos.as_ptr()));
        }

        // Modules submenu
        if let Ok(mod_menu) = CreatePopupMenu() {
            for (id, enabled, label) in [
                (ID_MOD_START, cfg.modules.start, "Botón Inicio"),
                (ID_MOD_APPS, cfg.modules.apps, "Apps abiertas / fijadas"),
                (ID_MOD_TRAY, cfg.modules.system_tray, "System Tray (^)"),
                (ID_MOD_VOL, cfg.modules.volume, "Volumen"),
                (ID_MOD_NET, cfg.modules.network, "Red"),
                (ID_MOD_BAT, cfg.modules.battery, "Batería (si aplica)"),
                (ID_MOD_CLOCK, cfg.modules.clock, "Reloj"),
                (ID_MOD_DESKTOP, cfg.modules.show_desktop, "Mostrar escritorio"),
            ] {
                let w = wide(label);
                let _ = AppendMenuW(
                    mod_menu,
                    if enabled {
                        MF_STRING | MF_CHECKED
                    } else {
                        MF_STRING
                    },
                    id,
                    PCWSTR(w.as_ptr()),
                );
            }
            let w_mods = wide("Módulos");
            let _ = AppendMenuW(root, MF_POPUP, mod_menu.0 as usize, PCWSTR(w_mods.as_ptr()));
        }

        let _ = AppendMenuW(root, MF_SEPARATOR, 0, PCWSTR::null());
        let w_set = wide("Configuración de TinyBar...");
        let _ = AppendMenuW(root, MF_STRING, ID_OPEN_SETTINGS, PCWSTR(w_set.as_ptr()));
        let w_cfg = wide("Abrir config.toml");
        let _ = AppendMenuW(root, MF_STRING, ID_OPEN_CONFIG, PCWSTR(w_cfg.as_ptr()));

        let w_quit = wide("Salir (restaurar barra de Windows)");
        let _ = AppendMenuW(root, MF_STRING, ID_QUIT, PCWSTR(w_quit.as_ptr()));

        let mut pt = POINT::default();
        let _ = GetCursorPos(&mut pt);
        let _ = SetForegroundWindow(hwnd);

        let cmd = TrackPopupMenu(
            root,
            TPM_LEFTALIGN | TPM_BOTTOMALIGN | TPM_RETURNCMD | TPM_NONOTIFY,
            pt.x,
            pt.y,
            0,
            hwnd,
            None,
        );
        let _ = DestroyMenu(root);

        match cmd.0 as usize {
            ID_MAT_ACRYLIC => MenuAction::SetMaterial(BackdropMaterial::Acrylic),
            ID_MAT_MICA => MenuAction::SetMaterial(BackdropMaterial::Mica),
            ID_MAT_MICA_ALT => MenuAction::SetMaterial(BackdropMaterial::MicaAlt),
            ID_MAT_SOLID => MenuAction::SetMaterial(BackdropMaterial::Solid),
            ID_MODE_FLOATING => MenuAction::SetMode(BarMode::Floating),
            ID_MODE_EDGE => MenuAction::SetMode(BarMode::Edge),
            ID_TOGGLE_COMPACT => MenuAction::ToggleCompactWidth,
            ID_TOGGLE_AUTOHIDE => MenuAction::ToggleAutoHide,
            ID_H_32 => MenuAction::SetHeight(36),
            ID_H_36 => MenuAction::SetHeight(40),
            ID_H_42 => MenuAction::SetHeight(44),
            ID_MOD_START => MenuAction::ToggleModule("start"),
            ID_MOD_APPS => MenuAction::ToggleModule("apps"),
            ID_MOD_TRAY => MenuAction::ToggleModule("system_tray"),
            ID_MOD_VOL => MenuAction::ToggleModule("volume"),
            ID_MOD_NET => MenuAction::ToggleModule("network"),
            ID_MOD_BAT => MenuAction::ToggleModule("battery"),
            ID_MOD_CLOCK => MenuAction::ToggleModule("clock"),
            ID_MOD_DESKTOP => MenuAction::ToggleModule("show_desktop"),
            ID_APP_PIN => app_target
                .map(|(idx, _)| MenuAction::PinOrUnpinApp(idx))
                .unwrap_or(MenuAction::None),
            ID_APP_CLOSE => app_target
                .map(|(idx, _)| MenuAction::CloseApp(idx))
                .unwrap_or(MenuAction::None),
            ID_OPEN_SETTINGS => MenuAction::OpenSettings,
            ID_OPEN_CONFIG => MenuAction::OpenConfig,
            ID_QUIT => MenuAction::Quit,
            _ => MenuAction::None,
        }
    }
}
