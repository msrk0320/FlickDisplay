<p align="center">
  <img src="assets/icon.png" width="112" alt="FlickDisplay Icon" />
</p>

# FlickDisplay

> **Twinkle Tray meets Blender's Pie Menu — for Windows 11 multi-monitor control and 1-click Share Mode.**

A tiny, **zero-dependency** native Rust + Win32 + Direct2D system tray utility that lets you toggle any combination of monitors, switch resolutions or primary display, and drop a 4K/ultrawide screen into **1080p @ 100% Share Mode** with a single flick.

## Why FlickDisplay?

- **`Win + P` breaks on 3+ monitors** — you can't toggle monitors 1 + 3 without 2, or quickly turn a drawing pen display (Huion / Wacom) on and off.
- **4K & ultrawide screens ruin screen sharing** — viewers on 14" laptops squint at tiny text. FlickDisplay gives you a 1-click reversible **Share Mode** that saves your exact pre-share topology + DPI scaling to disk (surviving reboots) and restores everything in one click.
- **Built like a real native utility** — **325 KB** single standalone `.exe` (no PowerShell, no `.NET` runtime, no `WebView2`, no Electron), idling at **< 4 MB RAM** with zero background polling.

## Features

- **Frosted-Glass Radial Pie Menu (`Ctrl+Alt+D`)**
  - **Hold-flick-release**: hold `Ctrl+Alt+D`, move toward a slice, release.
  - **Tap-and-click / number keys**: tap `Ctrl+Alt+D` quickly, then click a slice or press `1–9` (`Esc` closes).
  - Adaptive dark/light frosted backdrop blur rendered with Direct2D + DirectWrite.
- **Custom Frosted-Dark Tray Flyout**
  - **Live Drag-and-Snap Arrangement Canvas**: drag proportionally scaled monitor boxes (`1`, `2`, `3`) left, right, above, or below each other with magnetic edge-snapping — right inside the tray flyout.
  - Toggle any combination of connected displays on or off.
  - Instant **resolution chips** (16:9 & ultrawide-aware), **dynamic refresh rate (`Hz`) chips**, **orientation toggle (`0° / 90° / 180° / 270°`)**, and **★ Main** primary selector.
  - **+ Save Preset** (saves exact monitor **order/positions**, **orientation**, resolution, Hz, DPI scaling, and primary display to the pie menu) and **Sleep Displays** (1-click monitor power-off).
- **Unbreakable Safety Guarantees**
  - Never allows disabling all displays.
  - Always enables newly selected monitors *before* disabling old ones.
  - Automatic **15-second "Keep these display settings?"** countdown that reverts your exact layout & DPI scaling on timeout, Esc, or error.
- **Start with Windows** toggle built right into the tray right-click menu.

## Quick Start

1. Download `flickdisplay.exe` from Releases (or build from source below).
2. Run `flickdisplay.exe` — it appears silently in your system tray (no console window).
3. Press **`Ctrl+Alt+D`** for the radial pie menu, or **left-click** the tray icon for the full flyout.
4. Right-click the tray icon for **Start with Windows**, **Edit config.json**, and **Reload Config**.

## Configuration & Where Data Is Saved (`config.json`)

FlickDisplay is **portable-first**: it saves `config.json` and `share-restore.json` right next to `flickdisplay.exe` if that folder is writable, and automatically falls back to `%APPDATA%\FlickDisplay\` if run from a read-only folder (like `Program Files`). You can jump straight to it anytime via **Tray Right-Click → Open Data Folder**.

See [`config.example.json`](config.example.json):

- `hotkey`: Customize `modifiers` (`"ctrl"`, `"alt"`, `"shift"`, `"win"`) and `key` (e.g. `"D"`).
- `share`: Set `target_pattern` (`"PRIMARY"` or a wildcard like `"BenQ*"`), `width`, `height`, and `scale_percent`.
- `presets`: Add or rename pie slices using monitor name wildcards, or click **+ Save Preset** in the flyout to store each active monitor's exact `pos_x`/`pos_y` arrangement, `rotation` (`0/90/180/270`), resolution, `refresh_hz`, `scale_percent`, and `primary` flag.

## Build from Source

Requires Rust (MSVC toolchain on Windows 10/11):

```powershell
cargo test
cargo build --release
```

Output: `target\release\flickdisplay.exe` (single self-contained executable).

## License

MIT
