# TinyBar

Ultra-lightweight replacement taskbar and Start menu (**TinyStart**) for Windows 11, built from scratch in **Rust + Win32 + Direct2D/DirectWrite + Taffy**.

## Features

- **Native Windows 11 DWM Backdrops:** Switch live between **Acrylic**, **Mica**, **Mica Alt**, and **Solid**, with automatic Light/Dark mode support and hardware rounded corners.
- **Floating & Edge Modes:** Compact auto-fit width (*pill/dock* centered) or full-width edge bar, with customizable height (`36 / 42 / 46 px`).
- **Auto-Hide & Full-Screen Work Area:** Smoothly hides below the bottom edge so maximized windows use 100% of the screen behind the bar, and reveals smoothly on bottom-edge hover.
- **TinyStart Menu:** Instant Direct2D launcher with live search across classic `.lnk` and **UWP / Microsoft Store** apps (`shell:AppsFolder`), built-in quick calculator (`250 * 1.19` -> `Enter` to copy), quick system commands (`apagar`, `reiniciar`, `suspender`, `bloquear`, `config`), and solo Windows-key interception (without breaking `Win+*` shortcuts).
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
