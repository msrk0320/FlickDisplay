<p align="center">
  <img src="assets/icon.png" width="112" alt="FlickDisplay Icon" />
</p>

<h1 align="center">FlickDisplay</h1>

<p align="center">
  <strong>Twinkle Tray meets Blender's Pie Menu — for Windows 11 multi-monitor control, drag-to-arrange layouts, and 1-click Share Mode.</strong>
</p>

<p align="center">
  <code>516 KB single .exe</code> · <code>&lt; 4 MB idle RAM</code> · <code>0 dependencies</code> · <code>Pure Rust + Win32 + Direct2D</code>
</p>

---

## Why FlickDisplay?

- **`Win + P` breaks on 3+ monitors** — you can't toggle monitors `1 + 3` without `2`, or quickly switch a drawing pen display (Huion / Wacom) on and off.
- **4K & ultrawide screens ruin screen sharing** — viewers on 14" laptops squint at tiny text. FlickDisplay gives you a 1-click reversible **Share Mode** that saves your exact pre-share topology, orientation, and DPI scaling to disk (surviving reboots) and restores everything in one click.
- **Built like a real native utility** — **516 KB** single standalone `.exe` (with embedded multi-size `16–256 px` liquid-glass icon, no PowerShell, no `.NET` runtime, no `WebView2`, no Electron), idling at **< 4 MB RAM** with zero background polling.

## Features

- **Frosted-Glass Radial Pie Menu (`Ctrl+Alt+D`)**
  - **Hold-flick-release**: hold `Ctrl+Alt+D`, move toward a slice, release.
  - **Tap-and-click / number keys**: tap `Ctrl+Alt+D` quickly, then click a slice or press `1–9` (`Esc` closes).
  - Adaptive dark/light frosted backdrop blur rendered with Direct2D + DirectWrite.
- **Live Drag-and-Snap Arrangement Canvas (v0.3)**
  - Drag proportionally scaled monitor boxes (`1`, `2`, `3`) left, right, above, or below each other right inside the tray flyout at smooth 60fps.
  - Automatically snaps flush against the nearest edge (zero gaps, zero overlaps, Primary normalized to `(0, 0)`) and reflects live Portrait/Landscape orientation.
- **Custom Frosted-Dark Tray Flyout**
  - Toggle any combination of connected displays on or off.
  - Instant **resolution chips** (16:9 & ultrawide-aware), **dynamic refresh rate (`Hz`) chips**, **orientation toggle (`0° / 90° / 180° / 270°`)**, and **★ Main** primary selector.
  - **+ Save Preset** saves each active monitor's exact **order/positions**, **orientation**, resolution, Hz, DPI scaling, and primary display straight into your pie menu.
  - **Sleep Displays** (1-click monitor power-off in both the flyout and tray menu).
- **Unbreakable Safety Guarantees**
  - Never allows disabling all displays.
  - Always enables newly selected monitors *before* disabling old ones.
  - Automatic **15-second "Keep these display settings?"** countdown that reverts your exact layout, positions, orientation & DPI scaling on timeout, `Esc`, or error.
- **Start with Windows (Immediate or Delayed)** submenu built right into the tray right-click menu (`Off`, `Immediate`, `Delayed 15s / 30s / 60s`, or custom `startup_delay_secs`).
- **First-Run Quick Guide / Tutorial** shown automatically on first launch (and re-openable anytime from the tray menu or `--show-tutorial`).

## Quick Start

1. Download `flickdisplay.exe` from [**Releases**](https://github.com/msrk0320/FlickDisplay/releases/latest) (or build from source below).
2. Run `flickdisplay.exe` — it appears silently in your system tray (no console window).
3. Press **`Ctrl+Alt+D`** for the radial pie menu, or **left-click** the tray icon for the full flyout & arrangement canvas.
4. Right-click the tray icon for **Start with Windows** (Immediate or Delayed), **Quick Guide / Tutorial**, **Edit config.json**, **Open Data Folder**, **Reload Config**, and **Sleep Displays**.

## Configuration & Where Data Is Saved (`config.json`)

FlickDisplay is **portable-first**: it saves `config.json` and `share-restore.json` right next to `flickdisplay.exe` when that folder is writable, and automatically falls back to `%APPDATA%\FlickDisplay\` if run from a read-only folder (such as `Program Files`). Open the active folder anytime via **Tray Right-Click → Open Data Folder**.

See [`config.example.json`](config.example.json):

- `hotkey`: Customize `modifiers` (`"ctrl"`, `"alt"`, `"shift"`, `"win"`) and `key` (e.g. `"D"`).
- `share`: Set `target_pattern` (`"PRIMARY"` or a wildcard like `"BenQ*"`), `width`, `height`, and `scale_percent`.
- `presets`: Add or rename pie slices using monitor name wildcards, or click **+ Save Preset** in the flyout to store each active monitor's exact `pos_x`/`pos_y` arrangement, `rotation` (`0/90/180/270`), resolution, `refresh_hz`, `scale_percent`, and `primary` flag.
- `startup_delay_secs`: Default delay (in seconds, default `30`) used when **Start with Windows (Delayed)** is enabled (`flickdisplay.exe --delay <secs>`).
- `tutorial_seen`: Set to `true` automatically once the first-run Quick Guide has been closed (set back to `false` or run `--show-tutorial` to view it again).

## Changelog

- **v0.4.0** — Delayed Windows startup (`Start with Windows` submenu: Off / Immediate / Delayed 15s, 30s, 60s, or custom `--delay <secs>`); interactive 4-step Direct2D first-run Quick Guide / Tutorial; fixed stuck loading mouse cursor across all UI windows.
- **v0.3.0** — Live 60fps drag-and-snap monitor arrangement canvas inside the tray flyout; cached refresh-rate & DirectWrite rendering.
- **v0.2.0** — Exact monitor order/position & orientation (`0°/90°/180°/270°`) saving/restoring in presets & Share Mode; 1-click Rotate button; portable-first + `%APPDATA%\FlickDisplay` fallback + `Open Data Folder`; embedded multi-size liquid-glass app icon.
- **v0.1.0** — Initial native Rust + Win32 + Direct2D release: frosted-glass radial pie menu, 1-click Share Mode, resolution & Hz chips, Sleep Displays, 15s auto-revert safety.

## Build from Source

Requires Rust (MSVC toolchain + Windows 10/11 SDK `rc.exe`):

```powershell
cargo test
cargo build --release
```

Output: `target\release\flickdisplay.exe` (single self-contained executable).

## License

MIT
