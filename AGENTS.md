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
- `config.rs` — `%APPDATA%\tinybar\config.toml` load/save (never overwrites invalid user TOML), `BackdropMaterial`, `AccentPreset` (10 presets), `glass_opacity` (`0..=95`), `BarMode`, `PalettePosition` (`centered` / `top-center` / `bottom-center`, command palette default placement), `ModulesConfig`, and Windows startup registry (`HKCU\...\Run\TinyBar`).
- `theme.rs` — Centralized 2026/27 design tokens (`ThemePalette`), live Windows 11 DWM `AccentColor` reader (validated `REG_DWORD`), and 10 accent presets.
- `backdrop.rs` — True adjustable Acrylic translucency via `SetWindowCompositionAttribute(ACCENT_ENABLE_ACRYLICBLURBEHIND)` driven by `glass_opacity`, plus `DWMWA_SYSTEMBACKDROP_TYPE` for Mica / Mica Alt / Solid, `DWMWCP_ROUND`, and `DWMWA_COLOR_NONE`.
- `taskbar_native.rs` — Disables/hides `Shell_TrayWnd` & `Shell_SecondaryTrayWnd` (`EnableWindow(false)` + 0×0 `SetWindowRgn` + `SW_HIDE` + off-screen) with guaranteed restore on exit/panic, plus `SPI_SETWORKAREA` work-area reservation.
- `layout.rs` — Taffy Flexbox layout engine (`4px` grid: `36 / 40 / 44 px`), compact auto-fit width, and flush right-edge `ShowDesktop` zone.
- `renderer.rs` — Direct2D + DirectWrite renderer with `D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE`, gliding hover pill, and `icon_key`-keyed lift animations (0% idle CPU).
- `windows_track.rs` — Top-level window enumeration, app grouping, stable icon order (`STABLE_ORDER`), and focus/cycle/minimize activation.
- `icons.rs` — High-res icon extraction via `SHGetImageList(SHIL_EXTRALARGE)` (48×48) and `IShellItemImageFactory::GetImage` (64×64 for UWP `shell:AppsFolder\...`), avoiding double alpha premultiplication.
- `start_menu.rs` — **TinyStart Command Palette**: fused Start + Command Palette independent overlay (`Win` alone or Start button; centered per monitor, not anchored to the bar, DPI-only scaling). Sections: Recents (usage-ranked, `%APPDATA%\tinybar\palette_usage.txt`), AI providers (ChatGPT/Copilot prompt via URL; Gemini/Claude copy prompt + open site), Pinned, system commands, all apps (classic `.lnk` + UWP `shell:AppsFolder`), instant math calculator (safe clipboard copy), web search. Actions pane (`Tab`/right-click/`Ctrl+Enter`): open, run as admin (`Alt+Enter`), open containing folder, copy path/name. 2-step confirmation for Shutdown/Restart. Draggable by the search bar; dropped spot persists in `palette_pos.txt` and is clamped to the virtual screen. Default placement from `Config.palette_position` (`centered` / `top-center` / `bottom-center`).
- `calendar.rs` — GNOME-style Direct2D calendar popover with exact ISO-8601 week numbers, month navigation, and proportional scaling.
- `tray.rs` — Live System Tray icon grid (`HKCU\Control Panel\NotifyIconSettings` × live `EnumProcesses`), auto-hides `^` when count is 0, prunes stale bitmaps.
- `tooltip.rs` — Non-activating, click-through HiDPI glass tooltip pill.
- `settings_ui.rs` — Native Direct2D Settings window (*General*, *Apariencia*, *Módulos*, *Acerca de*) with `WM_DPICHANGED`, live material/opacity/accent/height/module controls, Arke-style accent circle selector, and the command palette position selector (General tab).
- `menu.rs` — Native Win32 right-click context menu.
- `system_info.rs` — WASAPI volume, `INetworkListManager` network, `GetSystemPowerStatus` battery, `GetLocalTime` clock, `Win+D` Show Desktop, `Win+A` Quick Settings, `Win+N` Notifications.

## Critical Win32 / Rust Invariants

1. **Never hold a `RefCell` borrow across Win32 calls that dispatch synchronous/modal messages** (`SetWindowPos`, `ShowWindow`, `SetForegroundWindow`, `DestroyWindow`, `TrackPopupMenu`). Always extract needed params, drop the borrow, then call Win32. Use `try_borrow*()` in every `wndproc` to prevent panics across `extern "system"`.
2. **Destroy `hwnd` on early-return init failures** in `ensure_init*()` helpers.
3. **Never add `EVENT_OBJECT_LOCATIONCHANGE` to the global WinEvent hook** — it floods `wndproc` and loops with `SetWindowPos`.
4. **Always use `D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE`** on transparent DWM Acrylic/Mica render targets, and clear to `rgba(0.0, 0.0, 0.0, 0.0)` when `BackdropMaterial::Acrylic` is active so `ACCENT_ENABLE_ACRYLICBLURBEHIND` shines through cleanly.
5. **Keep 0% idle CPU:** all animation timers (`TIMER_ANIM_ID`, etc.) must call `KillTimer` once settled.

## Visual Guide & Shared Settings Rules

- **Visual reference:** [Koimsurai/Arke](https://github.com/Koimsurai/Arke) (minimalist Rust/GPUI aesthetic: left sidebar navigation, grouped `54px` hairline cards, clean spacing, subtle borders over heavy drop shadows).
- **Single shared Settings page:** `src/settings_ui.rs` + `src/config.rs` (`%APPDATA%\tinybar\config.toml`) is the **only** configuration UI and source of truth for **both** TinyBar and the Command Palette (`TinyStart`). Never create a second settings window or config file. Any change (material, `glass_opacity`, accent, dark/light mode, etc.) must apply live to **both** via `WM_CONFIG_UPDATED` → `AppState::apply_theme_and_backdrop()`.
- **Accent color selector:** Must render as a clean row of **pure color circles only** (no text labels inside the card), with a crisp outer selection ring on active/hover following Arke's style.

## Integration Notes for Command Palette (TinyStart)

- Decision (user, 2026-12-17): **no separate `command_palette` module** — the palette is fused into `src/start_menu.rs` (TinyStart) as an independent centered overlay, opened by solo-`Win` (`WM_TOGGLE_START`) or the Start button. The anchor point only selects which monitor to center on; placement never depends on bar visibility or bar height (DPI-only scaling).
- Keep `TinyStart` synchronized with TinyBar via `sync_theme(material, accent, glass_opacity, dark)` in `AppState::apply_theme_and_backdrop()`. The palette is intentionally **excluded** from `AppState::poll_autohide()` (user decision): the bar may auto-hide behind the open palette; they are independent windows.
- Palette-specific settings (`palette_position`: `centered` / `top-center` / `bottom-center`) live inside `Config` (`src/config.rs`) and the shared `src/settings_ui.rs` (General tab). Dragging by the search bar stores a custom spot (`%APPDATA%\tinybar\palette_pos.txt`, clamped to the virtual screen) that wins until the mode changes.
- Invariant 1 applies to the slide-in timer and drag movement: compute the new position inside `try_borrow_mut()`, drop the borrow, then call `SetWindowPos`.
