use crate::config::{SavedMonitorLayout, SavedMonitorState, SavedShareState};
use std::collections::{HashMap, HashSet};
use std::mem::size_of;
use windows::Win32::Devices::Display::{
    DisplayConfigGetDeviceInfo, DisplayConfigSetDeviceInfo, GetDisplayConfigBufferSizes,
    QueryDisplayConfig, SetDisplayConfig, DISPLAYCONFIG_DEVICE_INFO_GET_SOURCE_NAME,
    DISPLAYCONFIG_DEVICE_INFO_GET_TARGET_NAME, DISPLAYCONFIG_DEVICE_INFO_GET_TARGET_PREFERRED_MODE,
    DISPLAYCONFIG_DEVICE_INFO_HEADER, DISPLAYCONFIG_DEVICE_INFO_TYPE, DISPLAYCONFIG_MODE_INFO,
    DISPLAYCONFIG_MODE_INFO_TYPE_SOURCE, DISPLAYCONFIG_MODE_INFO_TYPE_TARGET,
    DISPLAYCONFIG_PATH_INFO, DISPLAYCONFIG_ROTATION, DISPLAYCONFIG_ROTATION_IDENTITY,
    DISPLAYCONFIG_ROTATION_ROTATE180, DISPLAYCONFIG_ROTATION_ROTATE270,
    DISPLAYCONFIG_ROTATION_ROTATE90, DISPLAYCONFIG_SOURCE_DEVICE_NAME,
    DISPLAYCONFIG_TARGET_DEVICE_NAME, DISPLAYCONFIG_TARGET_PREFERRED_MODE, QDC_ALL_PATHS,
    QDC_ONLY_ACTIVE_PATHS, SDC_ALLOW_CHANGES, SDC_APPLY, SDC_SAVE_TO_DATABASE,
    SDC_USE_SUPPLIED_DISPLAY_CONFIG,
};
use windows::core::PCWSTR;
use windows::Win32::Foundation::{ERROR_SUCCESS, LPARAM, LUID, POINTL, WPARAM};
use windows::Win32::Graphics::Gdi::{
    ChangeDisplaySettingsExW, EnumDisplaySettingsW, CDS_UPDATEREGISTRY, DEVMODEW,
    DISP_CHANGE_SUCCESSFUL, DM_DISPLAYFREQUENCY, DM_PELSWIDTH, DM_PELSHEIGHT,
    ENUM_CURRENT_SETTINGS,
};
use windows::Win32::UI::WindowsAndMessaging::{PostMessageW, HWND_BROADCAST, SC_MONITORPOWER, WM_SYSCOMMAND};

const DISPLAYCONFIG_PATH_ACTIVE: u32 = 0x0000_0001;

const DPI_SCALES: &[u32] = &[100, 125, 150, 175, 200, 225, 250, 300, 350, 400, 450, 500];

#[repr(C)]
struct DisplayConfigSourceDpiScaleGet {
    header: DISPLAYCONFIG_DEVICE_INFO_HEADER,
    min_scale_rel: i32,
    cur_scale_rel: i32,
    max_scale_rel: i32,
}

#[repr(C)]
struct DisplayConfigSourceDpiScaleSet {
    header: DISPLAYCONFIG_DEVICE_INFO_HEADER,
    scale_rel: i32,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct DisplayKey {
    pub adapter_low: u32,
    pub adapter_high: i32,
    pub target_id: u32,
}

#[derive(Debug, Clone)]
pub struct MonitorInfo {
    pub key: DisplayKey,
    pub source_id: u32,
    pub name: String,
    pub gdi_name: String,
    pub active: bool,
    pub primary: bool,
    pub width: u32,
    pub height: u32,
    pub native_width: u32,
    pub native_height: u32,
    pub pos_x: i32,
    pub pos_y: i32,
    pub rotation: u32,
    pub scale_percent: u32,
    pub refresh_hz: u32,
}

#[derive(Debug, Clone)]
pub struct WantMonitor {
    pub on: bool,
    pub res: Option<(u32, u32)>,
    pub hz: Option<u32>,
    pub rotation: Option<u32>,
    pub pos: Option<(i32, i32)>,
}

#[derive(Debug, Clone)]
pub struct ChangePlan {
    pub enable: Vec<DisplayKey>,
    pub disable: Vec<DisplayKey>,
    pub resize: Vec<(DisplayKey, u32, u32)>,
    pub rotate: Vec<(DisplayKey, u32)>,
    pub reposition: Vec<(DisplayKey, i32, i32)>,
    pub refresh: Vec<(String, u32, u32, u32)>, // (gdi_name, w, h, hz)
    pub new_primary: Option<DisplayKey>,
    pub changed: bool,
    pub valid: bool,
}

pub fn rotation_to_degrees(r: DISPLAYCONFIG_ROTATION) -> u32 {
    match r {
        DISPLAYCONFIG_ROTATION_ROTATE90 => 90,
        DISPLAYCONFIG_ROTATION_ROTATE180 => 180,
        DISPLAYCONFIG_ROTATION_ROTATE270 => 270,
        _ => 0,
    }
}

pub fn degrees_to_rotation(deg: u32) -> DISPLAYCONFIG_ROTATION {
    match deg % 360 {
        90 => DISPLAYCONFIG_ROTATION_ROTATE90,
        180 => DISPLAYCONFIG_ROTATION_ROTATE180,
        270 => DISPLAYCONFIG_ROTATION_ROTATE270,
        _ => DISPLAYCONFIG_ROTATION_IDENTITY,
    }
}

pub fn next_rotation(deg: u32) -> u32 {
    match deg % 360 {
        0 => 90,
        90 => 180,
        180 => 270,
        _ => 0,
    }
}

#[derive(Clone)]
pub struct RawSnapshot {
    pub paths: Vec<DISPLAYCONFIG_PATH_INFO>,
    pub modes: Vec<DISPLAYCONFIG_MODE_INFO>,
    pub scales: HashMap<String, u32>,
}

/// Wildcard match supporting `*` and `?` (case-insensitive).
pub fn wildcard_match(text: &str, pattern: &str) -> bool {
    let t: Vec<char> = text.to_ascii_lowercase().chars().collect();
    let p: Vec<char> = pattern.to_ascii_lowercase().chars().collect();
    let (mut ti, mut pi) = (0usize, 0usize);
    let (mut star_p, mut star_t) = (None, 0usize);

    while ti < t.len() {
        if pi < p.len() && (p[pi] == '?' || p[pi] == t[ti]) {
            ti += 1;
            pi += 1;
        } else if pi < p.len() && p[pi] == '*' {
            star_p = Some(pi);
            star_t = ti;
            pi += 1;
        } else if let Some(sp) = star_p {
            pi = sp + 1;
            star_t += 1;
            ti = star_t;
        } else {
            return false;
        }
    }
    while pi < p.len() && p[pi] == '*' {
        pi += 1;
    }
    pi == p.len()
}

pub fn monitor_matches_patterns(m: &MonitorInfo, patterns: &[String]) -> bool {
    patterns.iter().any(|p| {
        if p.eq_ignore_ascii_case("PRIMARY") {
            m.primary
        } else {
            wildcard_match(&m.name, p)
        }
    })
}

pub fn is_preset_active(monitors: &[MonitorInfo], patterns: &[String]) -> bool {
    if monitors.is_empty() {
        return false;
    }
    let any_match = monitors.iter().any(|m| monitor_matches_patterns(m, patterns));
    if !any_match {
        return false;
    }
    monitors
        .iter()
        .all(|m| m.active == monitor_matches_patterns(m, patterns))
}

/// Standard resolution choices <= native, favoring ultrawide choices on ultrawide monitors.
pub fn res_choices(native_w: u32, native_h: u32) -> Vec<(u32, u32)> {
    let is_ultrawide = native_w * 9 > native_h * 18; // > 2.0 aspect ratio
    let candidates: &[(u32, u32)] = if is_ultrawide {
        &[
            (3840, 1600),
            (3440, 1440),
            (2560, 1080),
            (1920, 1080),
        ]
    } else {
        &[
            (3840, 2160),
            (2560, 1440),
            (1920, 1080),
            (1600, 900),
        ]
    };

    let mut out: Vec<(u32, u32)> = candidates
        .iter()
        .copied()
        .filter(|&(w, h)| w <= native_w && h <= native_h)
        .take(3)
        .collect();

    if native_w > 0 && native_h > 0 && !out.contains(&(native_w, native_h)) {
        out.insert(0, (native_w, native_h));
        out.truncate(3);
    }
    if out.is_empty() {
        out.push((1920, 1080));
    }
    out
}

/// Snaps `dragged_idx` flush against the nearest edge of another active monitor (no gaps, no overlaps),
/// with magnetic alignment to top/bottom/left/right edges, then normalizes so `primary_idx` sits at (0,0).
pub fn snap_monitor_rects(
    rects: &mut [(i32, i32, i32, i32)], // (x, y, w, h)
    dragged_idx: usize,
    primary_idx: usize,
) {
    if rects.len() < 2 || dragged_idx >= rects.len() {
        return;
    }
    let (dx, dy, dw, dh) = rects[dragged_idx];
    let dcx = dx + dw / 2;
    let dcy = dy + dh / 2;

    // Pick closest anchor monitor
    let mut best_anchor = None;
    let mut best_dist = i64::MAX;
    for (i, &(ax, ay, aw, ah)) in rects.iter().enumerate() {
        if i == dragged_idx {
            continue;
        }
        let acx = ax + aw / 2;
        let acy = ay + ah / 2;
        let dist = (dcx as i64 - acx as i64).pow(2) + (dcy as i64 - acy as i64).pow(2);
        if dist < best_dist {
            best_dist = dist;
            best_anchor = Some(i);
        }
    }

    let Some(ai) = best_anchor else { return };
    let (ax, ay, aw, ah) = rects[ai];

    // Evaluate 4 candidate flush positions around the anchor: Right, Left, Bottom, Top
    let snap_align = |val: i32, a_start: i32, a_len: i32, d_len: i32| -> i32 {
        let tol = 180;
        if (val - a_start).abs() <= tol {
            a_start
        } else if ((val + d_len) - (a_start + a_len)).abs() <= tol {
            a_start + a_len - d_len
        } else if ((val + d_len / 2) - (a_start + a_len / 2)).abs() <= tol {
            a_start + (a_len - d_len) / 2
        } else {
            val.clamp(a_start - d_len + 120, a_start + a_len - 120)
        }
    };

    let candidates = [
        (ax + aw, snap_align(dy, ay, ah, dh)), // Right of anchor
        (ax - dw, snap_align(dy, ay, ah, dh)), // Left of anchor
        (snap_align(dx, ax, aw, dw), ay + ah), // Below anchor
        (snap_align(dx, ax, aw, dw), ay - dh), // Above anchor
    ];

    let overlaps_any = |cx: i32, cy: i32| -> bool {
        rects.iter().enumerate().any(|(i, &(ox, oy, ow, oh))| {
            i != dragged_idx && cx < ox + ow && cx + dw > ox && cy < oy + oh && cy + dh > oy
        })
    };

    let mut chosen = candidates[0];
    let mut best_score = i64::MAX;
    for &(cx, cy) in &candidates {
        let penalty: i64 = if overlaps_any(cx, cy) { 1_000_000_000 } else { 0 };
        let dist = (cx as i64 - dx as i64).pow(2) + (cy as i64 - dy as i64).pow(2) + penalty;
        if dist < best_score {
            best_score = dist;
            chosen = (cx, cy);
        }
    }

    rects[dragged_idx].0 = chosen.0;
    rects[dragged_idx].1 = chosen.1;

    // Normalize so primary monitor sits at (0, 0)
    if primary_idx < rects.len() {
        let (px, py) = (rects[primary_idx].0, rects[primary_idx].1);
        for r in rects.iter_mut() {
            r.0 -= px;
            r.1 -= py;
        }
    }
}

/// Pure safety planner: computes enable-first / disable-last plan and rejects all-screens-off.
pub fn plan_changes(
    monitors: &[MonitorInfo],
    want: &HashMap<DisplayKey, WantMonitor>,
    wanted_primary: Option<&DisplayKey>,
) -> ChangePlan {
    let mut enable = Vec::new();
    let mut disable = Vec::new();
    let mut resize = Vec::new();
    let mut rotate = Vec::new();
    let mut reposition = Vec::new();
    let mut refresh = Vec::new();
    let mut staying: Vec<&MonitorInfo> = Vec::new();

    for m in monitors {
        let w = want.get(&m.key);
        let want_on = w.map(|x| x.on).unwrap_or(m.active);
        if want_on {
            staying.push(m);
        }
        if want_on && !m.active {
            enable.push(m.key.clone());
        }
        if !want_on && m.active {
            disable.push(m.key.clone());
        }
        if want_on {
            let (tw, th) = w.and_then(|x| x.res).unwrap_or((m.width, m.height));
            if let Some((rw, rh)) = w.and_then(|x| x.res) {
                if !m.active || m.width != rw || m.height != rh {
                    resize.push((m.key.clone(), rw, rh));
                }
            }
            if let Some(rot) = w.and_then(|x| x.rotation) {
                if m.active && (rot % 360) != (m.rotation % 360) {
                    rotate.push((m.key.clone(), rot % 360));
                }
            }
            if let Some((px, py)) = w.and_then(|x| x.pos) {
                if m.active && (px != m.pos_x || py != m.pos_y) {
                    reposition.push((m.key.clone(), px, py));
                }
            }
            if let Some(hz) = w.and_then(|x| x.hz) {
                if m.active && !m.gdi_name.is_empty() && hz > 0 && hz != m.refresh_hz {
                    refresh.push((m.gdi_name.clone(), tw, th, hz));
                }
            }
        }
    }

    let valid = !staying.is_empty();
    let pick_primary = wanted_primary
        .and_then(|wp| staying.iter().find(|m| &m.key == wp).copied())
        .or_else(|| staying.iter().find(|m| m.primary).copied())
        .or_else(|| staying.first().copied());

    let new_primary = pick_primary.and_then(|p| {
        if !p.primary {
            Some(p.key.clone())
        } else {
            None
        }
    });

    let changed = !enable.is_empty()
        || !disable.is_empty()
        || !resize.is_empty()
        || !rotate.is_empty()
        || !reposition.is_empty()
        || !refresh.is_empty()
        || new_primary.is_some();

    ChangePlan {
        enable,
        disable,
        resize,
        rotate,
        reposition,
        refresh,
        new_primary,
        changed,
        valid,
    }
}

fn query_ccd(flags: windows::Win32::Devices::Display::QUERY_DISPLAY_CONFIG_FLAGS) -> Result<(Vec<DISPLAYCONFIG_PATH_INFO>, Vec<DISPLAYCONFIG_MODE_INFO>), String> {
    unsafe {
        let mut path_count = 0u32;
        let mut mode_count = 0u32;
        let err = GetDisplayConfigBufferSizes(flags, &mut path_count, &mut mode_count);
        if err != ERROR_SUCCESS {
            return Err(format!("GetDisplayConfigBufferSizes failed: {:?}", err));
        }
        let mut paths = vec![DISPLAYCONFIG_PATH_INFO::default(); path_count as usize];
        let mut modes = vec![DISPLAYCONFIG_MODE_INFO::default(); mode_count as usize];
        let err = QueryDisplayConfig(
            flags,
            &mut path_count,
            paths.as_mut_ptr(),
            &mut mode_count,
            modes.as_mut_ptr(),
            None,
        );
        if err != ERROR_SUCCESS {
            return Err(format!("QueryDisplayConfig failed: {:?}", err));
        }
        paths.truncate(path_count as usize);
        modes.truncate(mode_count as usize);
        Ok((paths, modes))
    }
}

fn get_gdi_name(adapter: LUID, source_id: u32) -> String {
    unsafe {
        let mut src = DISPLAYCONFIG_SOURCE_DEVICE_NAME::default();
        src.header.r#type = DISPLAYCONFIG_DEVICE_INFO_GET_SOURCE_NAME;
        src.header.size = size_of::<DISPLAYCONFIG_SOURCE_DEVICE_NAME>() as u32;
        src.header.adapterId = adapter;
        src.header.id = source_id;
        if DisplayConfigGetDeviceInfo(&mut src.header) == 0 {
            let end = src
                .viewGdiDeviceName
                .iter()
                .position(|&c| c == 0)
                .unwrap_or(src.viewGdiDeviceName.len());
            return String::from_utf16_lossy(&src.viewGdiDeviceName[..end]);
        }
        String::new()
    }
}

/// Returns up to 4 distinct supported refresh rates (descending) for a monitor at (width, height).
pub fn supported_refresh_rates(gdi_name: &str, width: u32, height: u32) -> Vec<u32> {
    if gdi_name.is_empty() || width == 0 || height == 0 {
        return Vec::new();
    }
    let dev_w: Vec<u16> = gdi_name.encode_utf16().chain(std::iter::once(0)).collect();
    let mut rates: Vec<u32> = Vec::new();
    let mut idx = 0u32;
    unsafe {
        loop {
            let mut dm = DEVMODEW {
                dmSize: size_of::<DEVMODEW>() as u16,
                ..Default::default()
            };
            if !EnumDisplaySettingsW(
                PCWSTR(dev_w.as_ptr()),
                windows::Win32::Graphics::Gdi::ENUM_DISPLAY_SETTINGS_MODE(idx),
                &mut dm,
            )
            .as_bool()
            {
                break;
            }
            if dm.dmPelsWidth == width && dm.dmPelsHeight == height && dm.dmDisplayFrequency >= 30 {
                let hz = dm.dmDisplayFrequency;
                if !rates.contains(&hz) {
                    rates.push(hz);
                }
            }
            idx += 1;
            if idx > 512 {
                break;
            }
        }
    }
    rates.sort_unstable_by(|a, b| b.cmp(a));
    // Collapse near-duplicate 59/60 Hz pairs cleanly
    let mut clean: Vec<u32> = Vec::new();
    for hz in rates {
        if !clean.iter().any(|&x| x.abs_diff(hz) <= 1) {
            clean.push(hz);
        }
    }
    clean.truncate(4);
    clean
}

pub fn set_refresh_rate(gdi_name: &str, width: u32, height: u32, hz: u32) -> Result<(), String> {
    if gdi_name.is_empty() {
        return Err("Missing GDI device name for refresh rate change.".into());
    }
    let dev_w: Vec<u16> = gdi_name.encode_utf16().chain(std::iter::once(0)).collect();
    unsafe {
        let mut dm = DEVMODEW {
            dmSize: size_of::<DEVMODEW>() as u16,
            ..Default::default()
        };
        if !EnumDisplaySettingsW(PCWSTR(dev_w.as_ptr()), ENUM_CURRENT_SETTINGS, &mut dm).as_bool() {
            return Err(format!("Cannot read current mode for {gdi_name}"));
        }
        dm.dmPelsWidth = width;
        dm.dmPelsHeight = height;
        dm.dmDisplayFrequency = hz;
        dm.dmFields = DM_PELSWIDTH | DM_PELSHEIGHT | DM_DISPLAYFREQUENCY;
        let res = ChangeDisplaySettingsExW(
            PCWSTR(dev_w.as_ptr()),
            Some(&dm),
            None,
            CDS_UPDATEREGISTRY,
            None,
        );
        if res != DISP_CHANGE_SUCCESSFUL {
            return Err(format!("Failed to set {hz} Hz on {gdi_name} (code {:?})", res));
        }
    }
    Ok(())
}

/// Puts all monitors into low-power sleep mode (wakes automatically on mouse/key input).
pub fn sleep_monitors() {
    std::thread::spawn(|| {
        std::thread::sleep(std::time::Duration::from_millis(300));
        unsafe {
            let _ = PostMessageW(
                Some(HWND_BROADCAST),
                WM_SYSCOMMAND,
                WPARAM(SC_MONITORPOWER as usize),
                LPARAM(2),
            );
        }
    });
}

fn get_friendly_name(adapter: LUID, target_id: u32) -> String {
    unsafe {
        let mut name = DISPLAYCONFIG_TARGET_DEVICE_NAME::default();
        name.header.r#type = DISPLAYCONFIG_DEVICE_INFO_GET_TARGET_NAME;
        name.header.size = size_of::<DISPLAYCONFIG_TARGET_DEVICE_NAME>() as u32;
        name.header.adapterId = adapter;
        name.header.id = target_id;
        if DisplayConfigGetDeviceInfo(&mut name.header) == 0 {
            let end = name
                .monitorFriendlyDeviceName
                .iter()
                .position(|&c| c == 0)
                .unwrap_or(name.monitorFriendlyDeviceName.len());
            let s = String::from_utf16_lossy(&name.monitorFriendlyDeviceName[..end])
                .trim()
                .to_string();
            if !s.is_empty() {
                return s;
            }
        }
        format!("Display {}", target_id & 0xFFFF)
    }
}

fn get_preferred_mode(adapter: LUID, target_id: u32) -> (u32, u32) {
    unsafe {
        let mut pref = DISPLAYCONFIG_TARGET_PREFERRED_MODE::default();
        pref.header.r#type = DISPLAYCONFIG_DEVICE_INFO_GET_TARGET_PREFERRED_MODE;
        pref.header.size = size_of::<DISPLAYCONFIG_TARGET_PREFERRED_MODE>() as u32;
        pref.header.adapterId = adapter;
        pref.header.id = target_id;
        if DisplayConfigGetDeviceInfo(&mut pref.header) == 0 && pref.width > 0 && pref.height > 0 {
            return (pref.width, pref.height);
        }
        (1920, 1080)
    }
}

pub fn get_dpi_scale(adapter: LUID, source_id: u32) -> u32 {
    unsafe {
        let mut req = DisplayConfigSourceDpiScaleGet {
            header: DISPLAYCONFIG_DEVICE_INFO_HEADER {
                r#type: DISPLAYCONFIG_DEVICE_INFO_TYPE(-3),
                size: size_of::<DisplayConfigSourceDpiScaleGet>() as u32,
                adapterId: adapter,
                id: source_id,
            },
            min_scale_rel: 0,
            cur_scale_rel: 0,
            max_scale_rel: 0,
        };
        if DisplayConfigGetDeviceInfo(&mut req.header) == 0 {
            let recommended_idx = (-req.min_scale_rel).max(0) as usize;
            let cur_idx = (recommended_idx as i32 + req.cur_scale_rel).clamp(0, (DPI_SCALES.len() - 1) as i32) as usize;
            return DPI_SCALES[cur_idx];
        }
        100
    }
}

pub fn set_dpi_scale(adapter: LUID, source_id: u32, target_percent: u32) -> Result<(), String> {
    unsafe {
        let mut req = DisplayConfigSourceDpiScaleGet {
            header: DISPLAYCONFIG_DEVICE_INFO_HEADER {
                r#type: DISPLAYCONFIG_DEVICE_INFO_TYPE(-3),
                size: size_of::<DisplayConfigSourceDpiScaleGet>() as u32,
                adapterId: adapter,
                id: source_id,
            },
            min_scale_rel: 0,
            cur_scale_rel: 0,
            max_scale_rel: 0,
        };
        if DisplayConfigGetDeviceInfo(&mut req.header) != 0 {
            return Err("Failed to query DPI scale range".into());
        }
        let recommended_idx = (-req.min_scale_rel).max(0) as i32;
        let target_idx = DPI_SCALES
            .iter()
            .position(|&s| s == target_percent)
            .unwrap_or(0) as i32;
        let rel = (target_idx - recommended_idx).clamp(req.min_scale_rel, req.max_scale_rel);

        let mut set = DisplayConfigSourceDpiScaleSet {
            header: DISPLAYCONFIG_DEVICE_INFO_HEADER {
                r#type: DISPLAYCONFIG_DEVICE_INFO_TYPE(-4),
                size: size_of::<DisplayConfigSourceDpiScaleSet>() as u32,
                adapterId: adapter,
                id: source_id,
            },
            scale_rel: rel,
        };
        let status = DisplayConfigSetDeviceInfo(&mut set.header);
        if status != 0 {
            return Err(format!("Set DPI scale failed with status {status}"));
        }
        Ok(())
    }
}

/// Enumerate all connected displays (both active and currently disabled).
pub fn list_monitors() -> Result<Vec<MonitorInfo>, String> {
    let (paths, modes) = query_ccd(QDC_ALL_PATHS)?;
    let mut best_by_key: HashMap<DisplayKey, DISPLAYCONFIG_PATH_INFO> = HashMap::new();
    let mut order: Vec<DisplayKey> = Vec::new();

    for p in &paths {
        if !p.targetInfo.targetAvailable.as_bool() {
            continue;
        }
        let key = DisplayKey {
            adapter_low: p.targetInfo.adapterId.LowPart,
            adapter_high: p.targetInfo.adapterId.HighPart,
            target_id: p.targetInfo.id,
        };
        let is_active = (p.flags & DISPLAYCONFIG_PATH_ACTIVE) != 0;
        match best_by_key.get(&key) {
            None => {
                order.push(key.clone());
                best_by_key.insert(key, *p);
            }
            Some(prev) => {
                let prev_active = (prev.flags & DISPLAYCONFIG_PATH_ACTIVE) != 0;
                if is_active && !prev_active {
                    best_by_key.insert(key, *p);
                }
            }
        }
    }

    let mut result = Vec::with_capacity(order.len());
    for key in order {
        let p = best_by_key[&key];
        let adapter = p.targetInfo.adapterId;
        let active = (p.flags & DISPLAYCONFIG_PATH_ACTIVE) != 0;
        let name = get_friendly_name(adapter, p.targetInfo.id);
        let gdi_name = get_gdi_name(adapter, p.sourceInfo.id);
        let (native_width, native_height) = get_preferred_mode(adapter, p.targetInfo.id);

        let mut width = native_width;
        let mut height = native_height;
        let mut pos_x = 0;
        let mut pos_y = 0;
        let mut primary = false;
        let mut scale_percent = 100;
        let mut refresh_hz = 60;
        let rotation = rotation_to_degrees(p.targetInfo.rotation);

        if active {
            let src_idx = unsafe { p.sourceInfo.Anonymous.modeInfoIdx } as usize;
            if let Some(m) = modes.get(src_idx) {
                if m.infoType == DISPLAYCONFIG_MODE_INFO_TYPE_SOURCE {
                    let sm = unsafe { m.Anonymous.sourceMode };
                    width = sm.width;
                    height = sm.height;
                    pos_x = sm.position.x;
                    pos_y = sm.position.y;
                    primary = pos_x == 0 && pos_y == 0;
                }
            }
            let tgt_idx = unsafe { p.targetInfo.Anonymous.modeInfoIdx } as usize;
            if let Some(m) = modes.get(tgt_idx) {
                if m.infoType == DISPLAYCONFIG_MODE_INFO_TYPE_TARGET {
                    let vsync = unsafe { m.Anonymous.targetMode.targetVideoSignalInfo.vSyncFreq };
                    if vsync.Denominator > 0 {
                        refresh_hz = ((vsync.Numerator as f64 / vsync.Denominator as f64).round() as u32).max(1);
                    }
                }
            }
            scale_percent = get_dpi_scale(adapter, p.sourceInfo.id);
        }

        result.push(MonitorInfo {
            key,
            source_id: p.sourceInfo.id,
            name,
            gdi_name,
            active,
            primary,
            width,
            height,
            native_width,
            native_height,
            pos_x,
            pos_y,
            rotation,
            scale_percent,
            refresh_hz,
        });
    }

    // Sort primary first, then active, then by name for a clean deterministic UI.
    result.sort_by(|a, b| {
        b.primary
            .cmp(&a.primary)
            .then_with(|| b.active.cmp(&a.active))
            .then_with(|| a.name.cmp(&b.name))
    });
    Ok(result)
}

pub fn capture_raw_snapshot() -> Result<RawSnapshot, String> {
    let (paths, modes) = query_ccd(QDC_ONLY_ACTIVE_PATHS)?;
    let monitors = list_monitors()?;
    let mut scales = HashMap::new();
    for m in monitors.into_iter().filter(|m| m.active) {
        scales.insert(m.name, m.scale_percent);
    }
    Ok(RawSnapshot { paths, modes, scales })
}

pub fn restore_raw_snapshot(snap: &RawSnapshot) -> Result<(), String> {
    unsafe {
        let err = SetDisplayConfig(
            Some(&snap.paths),
            Some(&snap.modes),
            SDC_APPLY | SDC_USE_SUPPLIED_DISPLAY_CONFIG | SDC_ALLOW_CHANGES | SDC_SAVE_TO_DATABASE,
        );
        if err != ERROR_SUCCESS.0 as i32 {
            return Err(format!("SetDisplayConfig restore failed: {err}"));
        }
    }
    std::thread::sleep(std::time::Duration::from_millis(600));
    if let Ok(monitors) = list_monitors() {
        for m in monitors.into_iter().filter(|m| m.active) {
            if let Some(&scale) = snap.scales.get(&m.name) {
                let adapter = LUID {
                    LowPart: m.key.adapter_low,
                    HighPart: m.key.adapter_high,
                };
                let _ = set_dpi_scale(adapter, m.source_id, scale);
            }
        }
    }
    Ok(())
}

pub fn capture_saved_share_state() -> Result<SavedShareState, String> {
    let monitors = list_monitors()?;
    let mut saved = Vec::new();
    let mut scales = HashMap::new();
    for m in monitors.into_iter().filter(|m| m.active) {
        scales.insert(m.name.clone(), m.scale_percent);
        saved.push(SavedMonitorState {
            name: m.name,
            target_id: m.key.target_id,
            width: m.width,
            height: m.height,
            pos_x: m.pos_x,
            pos_y: m.pos_y,
            rotation: m.rotation,
            primary: m.primary,
        });
    }
    Ok(SavedShareState {
        monitors: saved,
        scales,
    })
}

/// Apply a ChangePlan safely: enable first, resize, set primary, disable last.
pub fn apply_plan(plan: &ChangePlan) -> Result<(), String> {
    if !plan.valid {
        return Err("Cannot disable all displays.".into());
    }
    if !plan.changed {
        return Ok(());
    }

    // 1. Enable newly requested monitors first
    if !plan.enable.is_empty() {
        enable_displays(&plan.enable)?;
        std::thread::sleep(std::time::Duration::from_millis(800));
    }

    // 2. Apply resolutions
    if !plan.resize.is_empty() {
        set_resolutions(&plan.resize)?;
        std::thread::sleep(std::time::Duration::from_millis(400));
    }

    // 2a. Apply orientations (rotation)
    if !plan.rotate.is_empty() {
        set_rotations(&plan.rotate)?;
        std::thread::sleep(std::time::Duration::from_millis(400));
    }

    // 2b. Apply refresh rates
    if !plan.refresh.is_empty() {
        for (gdi, w, h, hz) in &plan.refresh {
            set_refresh_rate(gdi, *w, *h, *hz)?;
        }
        std::thread::sleep(std::time::Duration::from_millis(300));
    }

    // 3. Switch primary display (shifts all sourceMode positions so new primary is at 0,0)
    if let Some(ref primary_key) = plan.new_primary {
        set_primary_display(primary_key)?;
        std::thread::sleep(std::time::Duration::from_millis(300));
    }

    // 3b. Apply custom dragged positions (monitor order / arrangement)
    if !plan.reposition.is_empty() {
        set_positions(&plan.reposition)?;
        std::thread::sleep(std::time::Duration::from_millis(300));
    }

    // 4. Disable unwanted displays last
    if !plan.disable.is_empty() {
        disable_displays(&plan.disable)?;
    }

    Ok(())
}

fn enable_displays(keys: &[DisplayKey]) -> Result<(), String> {
    let (all_paths, _all_modes) = query_ccd(QDC_ALL_PATHS)?;
    let (mut active_paths, mut active_modes) = query_ccd(QDC_ONLY_ACTIVE_PATHS)?;

    let mut used_sources: HashSet<(u32, i32, u32)> = active_paths
        .iter()
        .map(|p| (p.sourceInfo.adapterId.LowPart, p.sourceInfo.adapterId.HighPart, p.sourceInfo.id))
        .collect();

    for key in keys {
        // Already active?
        if active_paths.iter().any(|p| {
            p.targetInfo.adapterId.LowPart == key.adapter_low
                && p.targetInfo.adapterId.HighPart == key.adapter_high
                && p.targetInfo.id == key.target_id
        }) {
            continue;
        }
        // Pick an available path whose sourceId is not currently used
        let candidate = all_paths.iter().find(|p| {
            p.targetInfo.targetAvailable.as_bool()
                && p.targetInfo.adapterId.LowPart == key.adapter_low
                && p.targetInfo.adapterId.HighPart == key.adapter_high
                && p.targetInfo.id == key.target_id
                && !used_sources.contains(&(
                    p.sourceInfo.adapterId.LowPart,
                    p.sourceInfo.adapterId.HighPart,
                    p.sourceInfo.id,
                ))
        });

        if let Some(cand) = candidate {
            let mut new_path = *cand;
            new_path.flags |= DISPLAYCONFIG_PATH_ACTIVE;
            new_path.sourceInfo.Anonymous.modeInfoIdx = u32::MAX; // DISPLAYCONFIG_PATH_MODE_IDX_INVALID
            new_path.targetInfo.Anonymous.modeInfoIdx = u32::MAX;
            used_sources.insert((
                new_path.sourceInfo.adapterId.LowPart,
                new_path.sourceInfo.adapterId.HighPart,
                new_path.sourceInfo.id,
            ));
            active_paths.push(new_path);
        }
    }

    // Clear mode indices on existing paths? Keep existing modes valid; Windows fills invalid indices with SDC_ALLOW_CHANGES.
    unsafe {
        let err = SetDisplayConfig(
            Some(&active_paths),
            Some(&active_modes),
            SDC_APPLY | SDC_USE_SUPPLIED_DISPLAY_CONFIG | SDC_ALLOW_CHANGES | SDC_SAVE_TO_DATABASE,
        );
        if err != ERROR_SUCCESS.0 as i32 {
            // Fallback: let Windows auto-negotiate all modes if mixed mode indices fail
            for p in &mut active_paths {
                p.sourceInfo.Anonymous.modeInfoIdx = u32::MAX;
                p.targetInfo.Anonymous.modeInfoIdx = u32::MAX;
            }
            active_modes.clear();
            let err2 = SetDisplayConfig(
                Some(&active_paths),
                None,
                SDC_APPLY | SDC_USE_SUPPLIED_DISPLAY_CONFIG | SDC_ALLOW_CHANGES | SDC_SAVE_TO_DATABASE,
            );
            if err2 != ERROR_SUCCESS.0 as i32 {
                return Err(format!("Failed to enable display (error {err2})"));
            }
        }
    }
    Ok(())
}

fn disable_displays(keys: &[DisplayKey]) -> Result<(), String> {
    let (mut active_paths, active_modes) = query_ccd(QDC_ONLY_ACTIVE_PATHS)?;
    let drop_set: HashSet<&DisplayKey> = keys.iter().collect();
    active_paths.retain(|p| {
        let k = DisplayKey {
            adapter_low: p.targetInfo.adapterId.LowPart,
            adapter_high: p.targetInfo.adapterId.HighPart,
            target_id: p.targetInfo.id,
        };
        !drop_set.contains(&k)
    });
    if active_paths.is_empty() {
        return Err("Refusing to disable the last active display.".into());
    }
    unsafe {
        let err = SetDisplayConfig(
            Some(&active_paths),
            Some(&active_modes),
            SDC_APPLY | SDC_USE_SUPPLIED_DISPLAY_CONFIG | SDC_ALLOW_CHANGES | SDC_SAVE_TO_DATABASE,
        );
        if err != ERROR_SUCCESS.0 as i32 {
            return Err(format!("Failed to disable display (error {err})"));
        }
    }
    Ok(())
}

pub fn set_resolutions(changes: &[(DisplayKey, u32, u32)]) -> Result<(), String> {
    let (active_paths, mut active_modes) = query_ccd(QDC_ONLY_ACTIVE_PATHS)?;
    for (key, w, h) in changes {
        if let Some(p) = active_paths.iter().find(|p| {
            p.targetInfo.adapterId.LowPart == key.adapter_low
                && p.targetInfo.adapterId.HighPart == key.adapter_high
                && p.targetInfo.id == key.target_id
        }) {
            let idx = unsafe { p.sourceInfo.Anonymous.modeInfoIdx } as usize;
            if let Some(m) = active_modes.get_mut(idx) {
                if m.infoType == DISPLAYCONFIG_MODE_INFO_TYPE_SOURCE {
                    m.Anonymous.sourceMode.width = *w;
                    m.Anonymous.sourceMode.height = *h;
                }
            }
        }
    }
    unsafe {
        let err = SetDisplayConfig(
            Some(&active_paths),
            Some(&active_modes),
            SDC_APPLY | SDC_USE_SUPPLIED_DISPLAY_CONFIG | SDC_ALLOW_CHANGES | SDC_SAVE_TO_DATABASE,
        );
        if err != ERROR_SUCCESS.0 as i32 {
            return Err(format!("Failed to set resolution (error {err})"));
        }
    }
    Ok(())
}

pub fn set_positions(changes: &[(DisplayKey, i32, i32)]) -> Result<(), String> {
    let (active_paths, mut active_modes) = query_ccd(QDC_ONLY_ACTIVE_PATHS)?;
    for (key, px, py) in changes {
        if let Some(p) = active_paths.iter().find(|p| {
            p.targetInfo.adapterId.LowPart == key.adapter_low
                && p.targetInfo.adapterId.HighPart == key.adapter_high
                && p.targetInfo.id == key.target_id
        }) {
            let idx = unsafe { p.sourceInfo.Anonymous.modeInfoIdx } as usize;
            if let Some(m) = active_modes.get_mut(idx) {
                if m.infoType == DISPLAYCONFIG_MODE_INFO_TYPE_SOURCE {
                    unsafe {
                        m.Anonymous.sourceMode.position = POINTL { x: *px, y: *py };
                    }
                }
            }
        }
    }
    unsafe {
        let err = SetDisplayConfig(
            Some(&active_paths),
            Some(&active_modes),
            SDC_APPLY | SDC_USE_SUPPLIED_DISPLAY_CONFIG | SDC_ALLOW_CHANGES | SDC_SAVE_TO_DATABASE,
        );
        if err != ERROR_SUCCESS.0 as i32 {
            return Err(format!("Failed to rearrange displays (error {err})"));
        }
    }
    Ok(())
}

pub fn set_rotations(changes: &[(DisplayKey, u32)]) -> Result<(), String> {
    let (mut active_paths, mut active_modes) = query_ccd(QDC_ONLY_ACTIVE_PATHS)?;
    for (key, target_deg) in changes {
        if let Some(p) = active_paths.iter_mut().find(|p| {
            p.targetInfo.adapterId.LowPart == key.adapter_low
                && p.targetInfo.adapterId.HighPart == key.adapter_high
                && p.targetInfo.id == key.target_id
        }) {
            let old_deg = rotation_to_degrees(p.targetInfo.rotation);
            let old_portrait = old_deg == 90 || old_deg == 270;
            let new_portrait = (*target_deg % 360) == 90 || (*target_deg % 360) == 270;
            p.targetInfo.rotation = degrees_to_rotation(*target_deg);
            if old_portrait != new_portrait {
                let idx = unsafe { p.sourceInfo.Anonymous.modeInfoIdx } as usize;
                if let Some(m) = active_modes.get_mut(idx) {
                    if m.infoType == DISPLAYCONFIG_MODE_INFO_TYPE_SOURCE {
                        let w = unsafe { m.Anonymous.sourceMode.width };
                        let h = unsafe { m.Anonymous.sourceMode.height };
                        m.Anonymous.sourceMode.width = h;
                        m.Anonymous.sourceMode.height = w;
                    }
                }
            }
        }
    }
    unsafe {
        let err = SetDisplayConfig(
            Some(&active_paths),
            Some(&active_modes),
            SDC_APPLY | SDC_USE_SUPPLIED_DISPLAY_CONFIG | SDC_ALLOW_CHANGES | SDC_SAVE_TO_DATABASE,
        );
        if err != ERROR_SUCCESS.0 as i32 {
            return Err(format!("Failed to set display orientation (error {err})"));
        }
    }
    Ok(())
}

/// Applies exact saved positions (order/arrangement) and orientations for all active monitors.
pub fn apply_positions_and_rotations(targets: &[(DisplayKey, i32, i32, u32, u32, u32)]) -> Result<(), String> {
    let (mut active_paths, mut active_modes) = query_ccd(QDC_ONLY_ACTIVE_PATHS)?;
    for (key, pos_x, pos_y, width, height, deg) in targets {
        if let Some(p) = active_paths.iter_mut().find(|p| {
            p.targetInfo.adapterId.LowPart == key.adapter_low
                && p.targetInfo.adapterId.HighPart == key.adapter_high
                && p.targetInfo.id == key.target_id
        }) {
            p.targetInfo.rotation = degrees_to_rotation(*deg);
            let idx = unsafe { p.sourceInfo.Anonymous.modeInfoIdx } as usize;
            if let Some(m) = active_modes.get_mut(idx) {
                if m.infoType == DISPLAYCONFIG_MODE_INFO_TYPE_SOURCE {
                    unsafe {
                        m.Anonymous.sourceMode.position = POINTL { x: *pos_x, y: *pos_y };
                        if *width > 0 && *height > 0 {
                            m.Anonymous.sourceMode.width = *width;
                            m.Anonymous.sourceMode.height = *height;
                        }
                    }
                }
            }
        }
    }
    unsafe {
        let err = SetDisplayConfig(
            Some(&active_paths),
            Some(&active_modes),
            SDC_APPLY | SDC_USE_SUPPLIED_DISPLAY_CONFIG | SDC_ALLOW_CHANGES | SDC_SAVE_TO_DATABASE,
        );
        if err != ERROR_SUCCESS.0 as i32 {
            return Err(format!("Failed to restore monitor positions & orientation (error {err})"));
        }
    }
    Ok(())
}

/// Restores a full saved preset layout: active set, exact positions/order, orientation, resolution, Hz, DPI, primary.
pub fn apply_saved_layout(layout: &[SavedMonitorLayout]) -> Result<(), String> {
    let all = list_monitors()?;
    let mut want: HashMap<DisplayKey, WantMonitor> = HashMap::new();
    let mut wanted_primary: Option<DisplayKey> = None;

    for m in &all {
        if let Some(s) = layout.iter().find(|l| wildcard_match(&m.name, &l.name)) {
            if s.primary {
                wanted_primary = Some(m.key.clone());
            }
            want.insert(
                m.key.clone(),
                WantMonitor {
                    on: true,
                    res: Some((s.width, s.height)),
                    hz: None,
                    rotation: Some(s.rotation),
                    pos: Some((s.pos_x, s.pos_y)),
                },
            );
        } else {
            want.insert(
                m.key.clone(),
                WantMonitor {
                    on: false,
                    res: None,
                    hz: None,
                    rotation: None,
                    pos: None,
                },
            );
        }
    }

    let plan = plan_changes(&all, &want, wanted_primary.as_ref());
    if !plan.valid {
        return Err("No connected monitors match this saved preset layout.".into());
    }
    // 1. Enable/disable monitors first safely
    if !plan.enable.is_empty() {
        enable_displays(&plan.enable)?;
        std::thread::sleep(std::time::Duration::from_millis(800));
    }
    if !plan.disable.is_empty() {
        disable_displays(&plan.disable)?;
        std::thread::sleep(std::time::Duration::from_millis(400));
    }

    // 2. Apply exact positions (order), resolution, and orientation atomically
    let updated = list_monitors()?;
    let mut pos_targets = Vec::new();
    for m in updated.iter().filter(|m| m.active) {
        if let Some(s) = layout.iter().find(|l| wildcard_match(&m.name, &l.name)) {
            pos_targets.push((m.key.clone(), s.pos_x, s.pos_y, s.width, s.height, s.rotation));
        }
    }
    if !pos_targets.is_empty() {
        apply_positions_and_rotations(&pos_targets)?;
        std::thread::sleep(std::time::Duration::from_millis(500));
    }

    // 3. Apply refresh rates & DPI scales
    if let Ok(final_mons) = list_monitors() {
        for m in final_mons.into_iter().filter(|m| m.active) {
            if let Some(s) = layout.iter().find(|l| wildcard_match(&m.name, &l.name)) {
                if s.refresh_hz > 0 && s.refresh_hz != m.refresh_hz && !m.gdi_name.is_empty() {
                    let _ = set_refresh_rate(&m.gdi_name, m.width, m.height, s.refresh_hz);
                }
                if s.scale_percent >= 100 && s.scale_percent != m.scale_percent {
                    let adapter = LUID {
                        LowPart: m.key.adapter_low,
                        HighPart: m.key.adapter_high,
                    };
                    let _ = set_dpi_scale(adapter, m.source_id, s.scale_percent);
                }
            }
        }
    }
    Ok(())
}

pub fn set_primary_display(primary_key: &DisplayKey) -> Result<(), String> {
    let (active_paths, mut active_modes) = query_ccd(QDC_ONLY_ACTIVE_PATHS)?;
    let target_path = active_paths.iter().find(|p| {
        p.targetInfo.adapterId.LowPart == primary_key.adapter_low
            && p.targetInfo.adapterId.HighPart == primary_key.adapter_high
            && p.targetInfo.id == primary_key.target_id
    });
    let Some(tp) = target_path else {
        return Err("Target primary display is not active.".into());
    };
    let idx = unsafe { tp.sourceInfo.Anonymous.modeInfoIdx } as usize;
    let (dx, dy) = match active_modes.get(idx) {
        Some(m) if m.infoType == DISPLAYCONFIG_MODE_INFO_TYPE_SOURCE => unsafe {
            (m.Anonymous.sourceMode.position.x, m.Anonymous.sourceMode.position.y)
        },
        _ => return Err("Source mode missing for primary display.".into()),
    };
    if dx == 0 && dy == 0 {
        return Ok(());
    }
    for m in &mut active_modes {
        if m.infoType == DISPLAYCONFIG_MODE_INFO_TYPE_SOURCE {
            unsafe {
                m.Anonymous.sourceMode.position = POINTL {
                    x: m.Anonymous.sourceMode.position.x - dx,
                    y: m.Anonymous.sourceMode.position.y - dy,
                };
            }
        }
    }
    unsafe {
        let err = SetDisplayConfig(
            Some(&active_paths),
            Some(&active_modes),
            SDC_APPLY | SDC_USE_SUPPLIED_DISPLAY_CONFIG | SDC_ALLOW_CHANGES | SDC_SAVE_TO_DATABASE,
        );
        if err != ERROR_SUCCESS.0 as i32 {
            return Err(format!("Failed to set primary display (error {err})"));
        }
    }
    Ok(())
}

/// Restore a reboot-safe SavedShareState by matching monitors by friendly name (fallback target_id).
pub fn restore_saved_share_state(saved: &SavedShareState) -> Result<(), String> {
    let all = list_monitors()?;
    let mut want: HashMap<DisplayKey, WantMonitor> = HashMap::new();
    let mut wanted_primary: Option<DisplayKey> = None;

    for m in &all {
        let found = saved
            .monitors
            .iter()
            .find(|s| s.name == m.name || s.target_id == m.key.target_id);
        if let Some(s) = found {
            if s.primary {
                wanted_primary = Some(m.key.clone());
            }
            want.insert(
                m.key.clone(),
                WantMonitor {
                    on: true,
                    res: Some((s.width, s.height)),
                    hz: None,
                    rotation: Some(s.rotation),
                    pos: Some((s.pos_x, s.pos_y)),
                },
            );
        } else {
            want.insert(
                m.key.clone(),
                WantMonitor {
                    on: false,
                    res: None,
                    hz: None,
                    rotation: None,
                    pos: None,
                },
            );
        }
    }

    let plan = plan_changes(&all, &want, wanted_primary.as_ref());
    apply_plan(&plan)?;
    std::thread::sleep(std::time::Duration::from_millis(400));

    // Also restore exact monitor positions & orientations
    if let Ok(updated) = list_monitors() {
        let mut pos_targets = Vec::new();
        for m in updated.iter().filter(|m| m.active) {
            if let Some(s) = saved
                .monitors
                .iter()
                .find(|s| s.name == m.name || s.target_id == m.key.target_id)
            {
                pos_targets.push((m.key.clone(), s.pos_x, s.pos_y, s.width, s.height, s.rotation));
            }
        }
        if !pos_targets.is_empty() {
            let _ = apply_positions_and_rotations(&pos_targets);
            std::thread::sleep(std::time::Duration::from_millis(400));
        }
    }

    if let Ok(updated) = list_monitors() {
        for m in updated.into_iter().filter(|m| m.active) {
            if let Some(&scale) = saved.scales.get(&m.name) {
                let adapter = LUID {
                    LowPart: m.key.adapter_low,
                    HighPart: m.key.adapter_high,
                };
                let _ = set_dpi_scale(adapter, m.source_id, scale);
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fake_monitor(id: u32, name: &str, active: bool, primary: bool, w: u32, h: u32) -> MonitorInfo {
        MonitorInfo {
            key: DisplayKey {
                adapter_low: 1,
                adapter_high: 0,
                target_id: id,
            },
            source_id: id,
            name: name.into(),
            gdi_name: format!("\\\\.\\DISPLAY{id}"),
            active,
            primary,
            width: w,
            height: h,
            native_width: w,
            native_height: h,
            pos_x: if primary { 0 } else { 3840 },
            pos_y: 0,
            rotation: 0,
            scale_percent: 150,
            refresh_hz: 60,
        }
    }

    #[test]
    fn wildcard_matching_works() {
        assert!(wildcard_match("BenQ EW3270U", "BenQ*"));
        assert!(wildcard_match("Kamvas 20", "*kamvas*"));
        assert!(!wildcard_match("Dell U2720Q", "BenQ*"));
        assert!(wildcard_match("Anything", "*"));
    }

    #[test]
    fn resolution_choices_16_9_and_ultrawide() {
        let r4k = res_choices(3840, 2160);
        assert_eq!(r4k, vec![(3840, 2160), (2560, 1440), (1920, 1080)]);

        let ruw = res_choices(3440, 1440);
        assert_eq!(ruw, vec![(3440, 1440), (2560, 1080), (1920, 1080)]);
    }

    #[test]
    fn planner_prevents_all_off_and_orders_swap() {
        let m1 = fake_monitor(1, "Main 4K", true, true, 3840, 2160);
        let m2 = fake_monitor(2, "Pen Display", false, false, 1920, 1080);
        let screens = vec![m1.clone(), m2.clone()];

        // No change
        let mut want = HashMap::new();
        want.insert(m1.key.clone(), WantMonitor { on: true, res: Some((3840, 2160)), hz: Some(60), rotation: Some(0), pos: Some((0, 0)) });
        want.insert(m2.key.clone(), WantMonitor { on: false, res: Some((1920, 1080)), hz: None, rotation: None, pos: None });
        assert!(!plan_changes(&screens, &want, None).changed);

        // Rotate m1 -> 90 degrees detected
        want.insert(m1.key.clone(), WantMonitor { on: true, res: Some((3840, 2160)), hz: Some(60), rotation: Some(90), pos: Some((0, 0)) });
        let pr = plan_changes(&screens, &want, None);
        assert!(pr.changed && pr.rotate == vec![(m1.key.clone(), 90)]);

        // Swap: turn m1 off, m2 on -> m2 becomes primary
        want.insert(m1.key.clone(), WantMonitor { on: false, res: None, hz: None, rotation: None, pos: None });
        want.insert(m2.key.clone(), WantMonitor { on: true, res: Some((1920, 1080)), hz: None, rotation: None, pos: None });
        let p = plan_changes(&screens, &want, None);
        assert!(p.valid);
        assert_eq!(p.enable, vec![m2.key.clone()]);
        assert_eq!(p.disable, vec![m1.key.clone()]);
        assert_eq!(p.new_primary, Some(m2.key.clone()));

        // All off -> invalid!
        want.insert(m2.key.clone(), WantMonitor { on: false, res: None, hz: None, rotation: None, pos: None });
        assert!(!plan_changes(&screens, &want, None).valid);

        // Snap math: dragging monitor 2 to the left of monitor 1 snaps flush at x = -1920
        let mut rects = vec![(0, 0, 3840, 2160), (-2100, 40, 1920, 1080)];
        snap_monitor_rects(&mut rects, 1, 0);
        assert_eq!(rects[0], (0, 0, 3840, 2160));
        assert_eq!(rects[1], (-1920, 0, 1920, 1080));
    }

    #[test]
    fn read_only_live_ccd_query_succeeds() {
        let monitors = list_monitors().expect("QueryDisplayConfig should succeed on Windows");
        assert!(!monitors.is_empty(), "At least one monitor should be detected");
    }
}
