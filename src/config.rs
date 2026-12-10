use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use windows::core::PCWSTR;
use windows::Win32::System::Registry::{
    RegCloseKey, RegDeleteValueW, RegOpenKeyExW, RegQueryValueExW, RegSetValueExW, HKEY,
    HKEY_CURRENT_USER, KEY_READ, KEY_WRITE, REG_SZ,
};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SavedMonitorLayout {
    pub name: String,
    pub width: u32,
    pub height: u32,
    pub pos_x: i32,
    pub pos_y: i32,
    /// Degrees: 0 (Landscape), 90 (Portrait), 180 (Landscape flipped), 270 (Portrait flipped)
    #[serde(default)]
    pub rotation: u32,
    #[serde(default = "default_hz")]
    pub refresh_hz: u32,
    #[serde(default = "default_scale")]
    pub scale_percent: u32,
    #[serde(default)]
    pub primary: bool,
}

fn default_hz() -> u32 {
    60
}
fn default_scale() -> u32 {
    100
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Preset {
    pub label: String,
    pub note: String,
    /// Segoe Fluent Icons / MDL2 codepoint, e.g. 0xE7F4
    pub glyph: u32,
    /// Wildcard patterns matching monitor friendly names, e.g. ["BenQ*"] or ["*"]
    pub patterns: Vec<String>,
    /// Optional exact saved arrangement (positions, orientation, resolution, Hz, DPI, primary).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub layout: Vec<SavedMonitorLayout>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ShareConfig {
    /// Wildcard pattern for target monitor, or empty / "PRIMARY" to target the current primary screen.
    pub target_pattern: String,
    pub width: u32,
    pub height: u32,
    pub scale_percent: u32,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct HotkeyConfig {
    /// Modifiers: "ctrl", "alt", "shift", "win"
    pub modifiers: Vec<String>,
    /// Single ASCII key like "D"
    pub key: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AppConfig {
    pub hotkey: HotkeyConfig,
    pub share: ShareConfig,
    pub presets: Vec<Preset>,
    pub revert_timeout_secs: u32,
}

impl Default for AppConfig {
    fn default() -> Self {
        Self {
            hotkey: HotkeyConfig {
                modifiers: vec!["ctrl".into(), "alt".into()],
                key: "D".into(),
            },
            share: ShareConfig {
                target_pattern: "PRIMARY".into(),
                width: 1920,
                height: 1080,
                scale_percent: 100,
            },
            presets: vec![
                Preset {
                    label: "Primary".into(),
                    note: "main screen only".into(),
                    glyph: 0xE7F4,
                    patterns: vec!["PRIMARY".into()],
                    layout: Vec::new(),
                },
                Preset {
                    label: "All".into(),
                    note: "all screens on".into(),
                    glyph: 0xE8A9,
                    patterns: vec!["*".into()],
                    layout: Vec::new(),
                },
            ],
            revert_timeout_secs: 15,
        }
    }
}

/// Serializable snapshot stored in share-restore.json so Share Mode survives reboots.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SavedShareState {
    pub monitors: Vec<SavedMonitorState>,
    pub scales: HashMap<String, u32>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SavedMonitorState {
    pub name: String,
    pub target_id: u32,
    pub width: u32,
    pub height: u32,
    pub pos_x: i32,
    pub pos_y: i32,
    #[serde(default)]
    pub rotation: u32,
    pub primary: bool,
}

pub fn app_dir() -> PathBuf {
    std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(|d| d.to_path_buf()))
        .unwrap_or_else(|| PathBuf::from("."))
}

/// Portable-first data directory: saves next to flickdisplay.exe if writable,
/// otherwise falls back to %APPDATA%\FlickDisplay (e.g. when placed in Program Files).
pub fn data_dir() -> PathBuf {
    let exe_dir = app_dir();
    let probe = exe_dir.join(".flickdisplay_write_test");
    if fs::write(&probe, b"").is_ok() {
        let _ = fs::remove_file(&probe);
        return exe_dir;
    }
    if let Ok(appdata) = std::env::var("APPDATA") {
        let dir = PathBuf::from(appdata).join("FlickDisplay");
        let _ = fs::create_dir_all(&dir);
        return dir;
    }
    exe_dir
}

pub fn config_path() -> PathBuf {
    data_dir().join("config.json")
}

pub fn share_file_path() -> PathBuf {
    data_dir().join("share-restore.json")
}

pub fn load_or_create_config() -> AppConfig {
    let path = config_path();
    if let Ok(text) = fs::read_to_string(&path) {
        if let Ok(cfg) = serde_json::from_str::<AppConfig>(&text) {
            return cfg;
        }
    }
    let cfg = AppConfig::default();
    let _ = save_config(&cfg);
    cfg
}

pub fn save_config(cfg: &AppConfig) -> Result<(), String> {
    let path = config_path();
    let json = serde_json::to_string_pretty(cfg).map_err(|e| e.to_string())?;
    fs::write(&path, json).map_err(|e| format!("Failed to write {}: {e}", path.display()))
}

pub fn save_share_state(path: &Path, state: &SavedShareState) -> Result<(), String> {
    let json = serde_json::to_string_pretty(state).map_err(|e| e.to_string())?;
    fs::write(path, json).map_err(|e| format!("Failed to save share state: {e}"))
}

pub fn load_share_state(path: &Path) -> Result<SavedShareState, String> {
    let text = fs::read_to_string(path).map_err(|e| e.to_string())?;
    serde_json::from_str(&text).map_err(|e| e.to_string())
}

pub fn parse_hotkey_mods(mods: &[String]) -> u32 {
    // MOD_ALT = 0x1, MOD_CONTROL = 0x2, MOD_SHIFT = 0x4, MOD_WIN = 0x8, MOD_NOREPEAT = 0x4000
    let mut flags = 0x4000u32;
    for m in mods {
        match m.to_ascii_lowercase().as_str() {
            "alt" => flags |= 0x0001,
            "ctrl" | "control" => flags |= 0x0002,
            "shift" => flags |= 0x0004,
            "win" | "super" => flags |= 0x0008,
            _ => {}
        }
    }
    if flags == 0x4000 {
        flags |= 0x0002 | 0x0001; // fallback Ctrl+Alt
    }
    flags
}

pub fn parse_hotkey_vk(key: &str) -> u32 {
    let ch = key.trim().chars().next().unwrap_or('D').to_ascii_uppercase();
    if ch.is_ascii_alphanumeric() {
        ch as u32
    } else {
        'D' as u32
    }
}

pub fn hotkey_display_label(hk: &HotkeyConfig) -> String {
    let mut parts: Vec<String> = hk
        .modifiers
        .iter()
        .map(|m| match m.to_ascii_lowercase().as_str() {
            "ctrl" | "control" => "Ctrl".into(),
            "alt" => "Alt".into(),
            "shift" => "Shift".into(),
            "win" | "super" => "Win".into(),
            other => other.to_string(),
        })
        .collect();
    parts.push(hk.key.to_ascii_uppercase());
    parts.join("+")
}

fn to_wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

const RUN_KEY: &str = "Software\\Microsoft\\Windows\\CurrentVersion\\Run";
const RUN_VALUE: &str = "FlickDisplay";

pub fn is_autostart_enabled() -> bool {
    unsafe {
        let subkey = to_wide(RUN_KEY);
        let value = to_wide(RUN_VALUE);
        let mut hkey = HKEY::default();
        if RegOpenKeyExW(HKEY_CURRENT_USER, PCWSTR(subkey.as_ptr()), Some(0), KEY_READ, &mut hkey)
            .is_err()
        {
            return false;
        }
        let mut size = 0u32;
        let exists = RegQueryValueExW(hkey, PCWSTR(value.as_ptr()), None, None, None, Some(&mut size)).is_ok();
        let _ = RegCloseKey(hkey);
        exists
    }
}

pub fn set_autostart(enable: bool) -> Result<(), String> {
    unsafe {
        let subkey = to_wide(RUN_KEY);
        let value = to_wide(RUN_VALUE);
        let mut hkey = HKEY::default();
        RegOpenKeyExW(
            HKEY_CURRENT_USER,
            PCWSTR(subkey.as_ptr()),
            Some(0),
            KEY_WRITE,
            &mut hkey,
        )
        .ok()
        .map_err(|e| format!("Cannot open Run registry key: {e}"))?;

        let res = if enable {
            let exe = std::env::current_exe().map_err(|e| e.to_string())?;
            let cmd = format!("\"{}\"", exe.display());
            let wide = to_wide(&cmd);
            let bytes = std::slice::from_raw_parts(wide.as_ptr() as *const u8, wide.len() * 2);
            RegSetValueExW(hkey, PCWSTR(value.as_ptr()), Some(0), REG_SZ, Some(bytes))
                .ok()
                .map_err(|e| format!("Failed to enable autostart: {e}"))
        } else {
            let _ = RegDeleteValueW(hkey, PCWSTR(value.as_ptr()));
            Ok(())
        };
        let _ = RegCloseKey(hkey);
        res
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_config_roundtrip() {
        let cfg = AppConfig::default();
        let json = serde_json::to_string(&cfg).unwrap();
        let parsed: AppConfig = serde_json::from_str(&json).unwrap();
        assert_eq!(parsed.hotkey.key, "D");
        assert_eq!(parsed.share.width, 1920);
        assert_eq!(parsed.share.scale_percent, 100);
        assert_eq!(parsed.revert_timeout_secs, 15);
    }

    #[test]
    fn hotkey_parsing() {
        let mods = parse_hotkey_mods(&["ctrl".into(), "alt".into()]);
        assert_eq!(mods, 0x4003);
        assert_eq!(parse_hotkey_vk("d"), 0x44);
    }
}
