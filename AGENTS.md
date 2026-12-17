# TinyBar — Agent & Architecture Guide

Ultra-lightweight Windows 11 replacement taskbar, Start menu (**TinyStart**), GNOME-style calendar, System Tray, and Settings UI written in **Rust + Win32 + Direct2D/DirectWrite + Taffy**.

## Build & Verification Commands

This machine uses the **`stable-x86_64-pc-windows-gnu`** toolchain (MSVC `link.exe` is not on PATH):

```powershell
cargo +stable-x86_64-pc-windows-gnu clippy -- -D warnings
cargo +stable-x86_64-pc-windows-gnu test
cargo +stable-x86_64-pc-windows-gnu build --release
```

Output binary: `target/release/tinybar.exe` (~930 KB).
Emergency native taskbar restore: `tinybar.exe --restore`.

## Module Architecture (`src/`)

- `main.rs` — Single-instance mutex, Per-Monitor DPI Awareness V2, main message loop, `SetWinEventHook` (debounced via `REFRESH_PENDING`), `WH_KEYBOARD_LL` solo-Win-key interceptor, auto-hide multi-monitor polling (`MonitorFromWindow`), and live config sync (`WM_CONFIG_UPDATED`).
- `config.rs` — `%APPDATA%\tinybar\config.toml` load/save (never overwrites invalid user TOML), `BackdropMaterial`, `AccentPreset` (10 presets), `glass_opacity` (`0..=95`), `BarMode`, `ModulesConfig`, and Windows startup registry (`HKCU\...\Run\TinyBar`).
- `theme.rs` — Centralized 2026/27 design tokens (`ThemePalette`), live Windows 11 DWM `AccentColor` reader (validated `REG_DWORD`), and 10 accent presets.
- `backdrop.rs` — True adjustable Acrylic translucency via `SetWindowCompositionAttribute(ACCENT_ENABLE_ACRYLICBLURBEHIND)` driven by `glass_opacity`, plus `DWMWA_SYSTEMBACKDROP_TYPE` for Mica / Mica Alt / Solid, `DWMWCP_ROUND`, and `DWMWA_COLOR_NONE`.
- `taskbar_native.rs` — Disables/hides `Shell_TrayWnd` & `Shell_SecondaryTrayWnd` (`EnableWindow(false)` + 0×0 `SetWindowRgn` + `SW_HIDE` + off-screen) with guaranteed restore on exit/panic, plus `SPI_SETWORKAREA` work-area reservation.
- `layout.rs` — Taffy Flexbox layout engine (`4px` grid: `36 / 40 / 44 px`), compact auto-fit width, and flush right-edge `ShowDesktop` zone.
- `renderer.rs` — Direct2D + DirectWrite renderer with `D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE`, gliding hover pill, and `icon_key`-keyed lift animations (0% idle CPU).
- `windows_track.rs` — Top-level window enumeration, app grouping, stable icon order (`STABLE_ORDER`), and focus/cycle/minimize activation.
- `icons.rs` — High-res icon extraction via `SHGetImageList(SHIL_EXTRALARGE)` (48×48) and `IShellItemImageFactory::GetImage` (64×64 for UWP `shell:AppsFolder\...`), avoiding double alpha premultiplication.
- `start_menu.rs` — **TinyStart** Direct2D launcher (classic `.lnk` + UWP `shell:AppsFolder`, instant math calculator with safe clipboard copy, 2-step confirmation for Shutdown/Restart, proportional scaling to bar height).
- `calendar.rs` — GNOME-style Direct2D calendar popover with exact ISO-8601 week numbers, month navigation, and proportional scaling.
- `tray.rs` — Live System Tray icon grid (`HKCU\Control Panel\NotifyIconSettings` × live `EnumProcesses`), auto-hides `^` when count is 0, prunes stale bitmaps.
- `tooltip.rs` — Non-activating, click-through HiDPI glass tooltip pill.
- `settings_ui.rs` — Native Direct2D Settings window (*General*, *Apariencia*, *Módulos*, *Acerca de*) with `WM_DPICHANGED`, live material/opacity/accent/height/module controls.
- `menu.rs` — Native Win32 right-click context menu.
- `system_info.rs` — WASAPI volume, `INetworkListManager` network, `GetSystemPowerStatus` battery, `GetLocalTime` clock, `Win+D` Show Desktop, `Win+A` Quick Settings, `Win+N` Notifications.

## Critical Win32 / Rust Invariants

1. **Never hold a `RefCell` borrow across Win32 calls that dispatch synchronous/modal messages** (`SetWindowPos`, `ShowWindow`, `SetForegroundWindow`, `DestroyWindow`, `TrackPopupMenu`). Always extract needed params, drop the borrow, then call Win32. Use `try_borrow*()` in every `wndproc` to prevent panics across `extern "system"`.
2. **Destroy `hwnd` on early-return init failures** in `ensure_init*()` helpers.
3. **Never add `EVENT_OBJECT_LOCATIONCHANGE` to the global WinEvent hook** — it floods `wndproc` and loops with `SetWindowPos`.
4. **Always use `D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE`** on transparent DWM Acrylic/Mica render targets, and clear to `rgba(0.0, 0.0, 0.0, 0.0)` when `BackdropMaterial::Acrylic` is active so `ACCENT_ENABLE_ACRYLICBLURBEHIND` shines through cleanly.
5. **Keep 0% idle CPU:** all animation timers (`TIMER_ANIM_ID`, etc.) must call `KillTimer` once settled.

## Integration Notes for Upcoming Command Palette

- Register the new module as `mod command_palette;` in `src/main.rs`.
- Follow the exact same HiDPI Direct2D popup pattern as `src/start_menu.rs` (`ensure_init`, `sync_theme(material, accent, glass_opacity, dark)`, `is_open()`, `toggle(...)`).
- Hook `command_palette::sync_theme(...)` into `AppState::apply_theme_and_backdrop()` and include `command_palette::is_open()` in `AppState::poll_autohide()` so TinyBar never auto-hides while the Command Palette is open.
- Can be triggered via a global hotkey or `WH_KEYBOARD_LL` (e.g. `Alt+Space` or `Ctrl+Space`) posting a custom `WM_APP + N` message to `MAIN_HWND`.
