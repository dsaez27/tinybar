# TinyBar

Ultra-lightweight replacement taskbar and Start menu (**TinyStart**) for Windows 11, built from scratch in **Rust + Win32 + Direct2D/DirectWrite + Taffy**.

## Features

- **Native Windows 11 DWM Backdrops:** Switch live between **Acrylic**, **Mica**, **Mica Alt**, and **Solid**, with automatic Light/Dark mode support and hardware rounded corners.
- **Floating & Edge Modes:** Compact auto-fit width (*pill/dock* centered) or full-width edge bar, with 4px-grid height presets (`36 / 40 / 44 px`).
- **Unified 2026/27 Theme System:** Live accent color selector (*Windows DWM auto*, *Azul Fluent*, *Esmeralda*, *Violeta*, *Ámbar*, *Neutro*) with 1px specular glass rims and calm hover physics.
- **GNOME-Style Calendar Popover:** Click the clock for a Direct2D calendar with ISO-8601 week numbers, month navigation (arrows/wheel/keys), and quick Notifications shortcut.
- **Show Desktop Zone:** Full-height right-edge Show Desktop sliver (`Win + D`) matching Windows' Fitts's Law feel.
- **Auto-Hide & Full-Screen Work Area:** Smoothly hides below the bottom edge so maximized windows use 100% of the screen behind the bar, and reveals smoothly on bottom-edge hover.
- **TinyStart Command Palette:** Windows Command Palette-style launcher (solo `Win` key, without breaking `Win+*` shortcuts) fused with the Start menu: live search across classic `.lnk` and **UWP / Microsoft Store** apps (`shell:AppsFolder`), **Recents** ranked by usage, built-in quick calculator (`250 * 1.19` -> `Enter` to copy), quick system commands (`apagar`, `reiniciar`, `suspender`, `bloquear`, `config`), web search, and a contextual **Actions pane** (`Tab` / right-click: run as administrator, open containing folder, copy path/name). **AI built in:** ask ChatGPT or Copilot with the prompt in the URL, or Gemini/Claude with the prompt copied to the clipboard.
- **Glass System Tray (`^`):** Automatically hides the chevron when no background apps are running; displays a crisp high-res icon grid with floating glass tooltips.
- **Stable App Grouping & Controls:** Groups multiple windows of the same app with indicator dots, keeps stable icon order across focus switches, mouse wheel volume control, floating glass tooltips, and fluid on-demand animations (~0% idle CPU).
- **Native Settings Window:** Arke-inspired Direct2D Settings UI (*General*, *Apariencia*, *Módulos*, *Acerca de*) with Windows startup toggle and live reload.
- **Safe Taskbar Replacement:** Automatically restores the native Windows taskbar on exit or panic. Emergency CLI restore: `tinybar.exe --restore`.

## Build

Requires Rust (`x86_64-pc-windows-gnu` or `x86_64-pc-windows-msvc`) on Windows 11:

```powershell
cargo build --release
```

The single native executable is generated at `target/release/tinybar.exe` (~930 KB).
