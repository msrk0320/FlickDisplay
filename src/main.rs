#![windows_subsystem = "windows"]

mod config;
mod display;
mod keep_dialog;
mod panel;
mod pie;

use config::{
    config_path, data_dir, hotkey_display_label, is_autostart_enabled, load_or_create_config,
    load_share_state, parse_hotkey_mods, parse_hotkey_vk, save_config, save_share_state,
    set_autostart, share_file_path, AppConfig, Preset, SavedMonitorLayout,
};
use display::{
    apply_plan, apply_saved_layout, capture_raw_snapshot, capture_saved_share_state,
    is_preset_active, list_monitors, monitor_matches_patterns, plan_changes, restore_raw_snapshot,
    restore_saved_share_state, set_dpi_scale, set_resolutions, sleep_monitors, wildcard_match,
    WantMonitor,
};
use keep_dialog::show_keep_dialog;
use panel::{close_panel, show_panel, PanelAction};
use pie::{close_pie, show_pie, PieAction, PieItem};
use std::cell::RefCell;
use std::collections::HashMap;
use std::fs;
use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{ERROR_ALREADY_EXISTS, GetLastError, HWND, LPARAM, LRESULT, LUID, POINT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    CreateBitmap, CreateCompatibleDC, CreateDIBSection, DeleteDC, DeleteObject, GetDC, ReleaseDC,
    BITMAPINFO, BITMAPINFOHEADER, BI_RGB, DIB_RGB_COLORS,
};
use windows::Win32::System::Com::{CoInitializeEx, CoUninitialize, COINIT_APARTMENTTHREADED};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::ProcessStatus::{
    EmptyWorkingSet, GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS,
};
use windows::Win32::System::Threading::{CreateMutexW, GetCurrentProcess};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    RegisterHotKey, UnregisterHotKey, HOT_KEY_MODIFIERS,
};
use windows::Win32::UI::Shell::{
    ShellExecuteW, Shell_NotifyIconW, NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE,
    NIM_MODIFY, NOTIFYICONDATAW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CreateIconIndirect, CreatePopupMenu, CreateWindowExW, DefWindowProcW,
    DestroyIcon, DestroyMenu, DestroyWindow, DispatchMessageW, GetCursorPos, GetMessageW,
    LoadImageW, MessageBoxW, PostQuitMessage, RegisterClassW, SetForegroundWindow, TrackPopupMenu,
    TranslateMessage, HICON, HWND_MESSAGE, ICONINFO, IMAGE_ICON, LR_DEFAULTCOLOR, MB_ICONERROR,
    MB_ICONINFORMATION, MB_OK, MB_YESNO, MF_CHECKED, MF_SEPARATOR, MF_STRING, MF_UNCHECKED, MSG,
    SW_SHOWNORMAL, TPM_BOTTOMALIGN, TPM_LEFTALIGN, WM_APP, WM_COMMAND, WM_HOTKEY, WM_LBUTTONUP,
    WM_RBUTTONUP, WNDCLASSW, WS_OVERLAPPED,
};

const WM_TRAY: u32 = WM_APP + 1;
const HOTKEY_ID: i32 = 1;

const CMD_OPEN_PANEL: usize = 1001;
const CMD_OPEN_PIE: usize = 1002;
const CMD_TOGGLE_SHARE: usize = 1003;
const CMD_AUTOSTART: usize = 1004;
const CMD_OPEN_CONFIG: usize = 1005;
const CMD_RELOAD_CONFIG: usize = 1006;
const CMD_SLEEP_DISPLAYS: usize = 1008;
const CMD_OPEN_DATA_DIR: usize = 1009;
const CMD_EXIT: usize = 1007;

struct AppState {
    hwnd: HWND,
    cfg: AppConfig,
    busy: bool,
    tray_icon: HICON,
}

thread_local! {
    static APP: RefCell<Option<AppState>> = const { RefCell::new(None) };
}

fn to_wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn show_msg(text: &str, is_error: bool) {
    unsafe {
        let t = to_wide(text);
        let flags = MB_OK | if is_error { MB_ICONERROR } else { MB_ICONINFORMATION };
        let _ = MessageBoxW(None, PCWSTR(t.as_ptr()), w!("FlickDisplay"), flags);
    }
}

fn confirm_msg(text: &str) -> bool {
    unsafe {
        let t = to_wide(text);
        MessageBoxW(None, PCWSTR(t.as_ptr()), w!("FlickDisplay"), MB_YESNO | MB_ICONINFORMATION).0 == 6 // IDYES
    }
}

/// Loads the embedded liquid-glass app icon (resource ID 1) for normal mode,
/// or generates a high-visibility warm-amber Share Mode icon when Share Mode is active.
fn create_tray_icon(sharing: bool) -> HICON {
    if !sharing {
        unsafe {
            if let Ok(hinst) = GetModuleHandleW(None) {
                if let Ok(h) = LoadImageW(
                    Some(hinst.into()),
                    PCWSTR(1 as *const u16),
                    IMAGE_ICON,
                    32,
                    32,
                    LR_DEFAULTCOLOR,
                ) {
                    if !h.is_invalid() {
                        return HICON(h.0);
                    }
                }
            }
        }
    }
    let w = 32i32;
    let h = 32i32;
    unsafe {
        let screen_dc = GetDC(None);
        let mem_dc = CreateCompatibleDC(Some(screen_dc));
        let mut bmi = BITMAPINFO::default();
        bmi.bmiHeader.biSize = std::mem::size_of::<BITMAPINFOHEADER>() as u32;
        bmi.bmiHeader.biWidth = w;
        bmi.bmiHeader.biHeight = -h;
        bmi.bmiHeader.biPlanes = 1;
        bmi.bmiHeader.biBitCount = 32;
        bmi.bmiHeader.biCompression = BI_RGB.0;

        let mut bits_ptr: *mut std::ffi::c_void = std::ptr::null_mut();
        let hbm_color = CreateDIBSection(Some(screen_dc), &bmi, DIB_RGB_COLORS, &mut bits_ptr, None, 0)
            .expect("DIB creation failed");

        if !bits_ptr.is_null() {
            let px = std::slice::from_raw_parts_mut(bits_ptr as *mut u8, (w * h * 4) as usize);
            px.fill(0);
            let set_px = |buf: &mut [u8], x: i32, y: i32, r: u8, g: u8, b: u8, a: u8| {
                if x >= 0 && x < w && y >= 0 && y < h {
                    let i = ((y * w + x) * 4) as usize;
                    buf[i] = b;
                    buf[i + 1] = g;
                    buf[i + 2] = r;
                    buf[i + 3] = a;
                }
            };
            // White monitor bezel (x: 3..29, y: 4..22)
            for y in 4..=22 {
                for x in 3..=28 {
                    let border = x <= 5 || x >= 26 || y <= 6 || y >= 20;
                    if border {
                        set_px(px, x, y, 245, 245, 248, 255);
                    }
                }
            }
            // Stand / accent bar (sky blue normal, warm amber in Share Mode)
            let (ar, ag, ab) = if sharing { (245, 166, 35) } else { (76, 194, 255) };
            for y in 25..=28 {
                for x in 10..=21 {
                    set_px(px, x, y, ar, ag, ab, 255);
                }
            }
            if sharing {
                // Small amber indicator dot inside screen
                for y in 11..=15 {
                    for x in 14..=18 {
                        set_px(px, x, y, ar, ag, ab, 255);
                    }
                }
            }
        }

        let mask_bytes = vec![0u8; (w * h / 8) as usize];
        let hbm_mask = CreateBitmap(w, h, 1, 1, Some(mask_bytes.as_ptr() as *const _));

        let info = ICONINFO {
            fIcon: true.into(),
            xHotspot: 0,
            yHotspot: 0,
            hbmMask: hbm_mask,
            hbmColor: hbm_color,
        };
        let icon = CreateIconIndirect(&info).unwrap_or_default();

        let _ = DeleteObject(hbm_color.into());
        let _ = DeleteObject(hbm_mask.into());
        let _ = DeleteDC(mem_dc);
        ReleaseDC(None, screen_dc);
        icon
    }
}

fn update_tray_visuals() {
    let sharing = share_file_path().exists();
    APP.with(|cell| {
        let mut borrow = cell.borrow_mut();
        let Some(st) = borrow.as_mut() else {
            return;
        };
        let new_icon = create_tray_icon(sharing);
        let old_icon = st.tray_icon;
        st.tray_icon = new_icon;

        let tip_str = if sharing {
            format!("FlickDisplay · Share Mode Active ({})", hotkey_display_label(&st.cfg.hotkey))
        } else {
            format!("FlickDisplay · {}", hotkey_display_label(&st.cfg.hotkey))
        };

        let mut nid = NOTIFYICONDATAW {
            cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: st.hwnd,
            uID: 1,
            uFlags: NIF_ICON | NIF_TIP,
            hIcon: new_icon,
            ..Default::default()
        };
        let tip_w: Vec<u16> = tip_str.encode_utf16().take(127).collect();
        nid.szTip[..tip_w.len()].copy_from_slice(&tip_w);
        unsafe {
            let _ = Shell_NotifyIconW(NIM_MODIFY, &nid);
            if !old_icon.is_invalid() {
                let _ = DestroyIcon(old_icon);
            }
        }
    });
}

fn invoke_display_change<F: FnOnce() -> Result<(), String>>(apply_fn: F) -> bool {
    let already_busy = APP.with(|cell| cell.borrow().as_ref().map(|s| s.busy).unwrap_or(true));
    if already_busy {
        return false;
    }
    let timeout = APP.with(|cell| {
        let mut b = cell.borrow_mut();
        if let Some(s) = b.as_mut() {
            s.busy = true;
            s.cfg.revert_timeout_secs
        } else {
            15
        }
    });

    let before = capture_raw_snapshot();
    let result = (|| -> Result<bool, String> {
        let snap = before?;
        apply_fn()?;
        std::thread::sleep(std::time::Duration::from_millis(700));
        if show_keep_dialog(timeout) {
            return Ok(true);
        }
        restore_raw_snapshot(&snap)?;
        Ok(false)
    })();

    APP.with(|cell| {
        if let Some(s) = cell.borrow_mut().as_mut() {
            s.busy = false;
        }
    });

    match result {
        Ok(kept) => kept,
        Err(err) => {
            show_msg(&format!("Display change failed:\n{err}"), true);
            false
        }
    }
}

fn toggle_share_mode() {
    let share_path = share_file_path();
    if share_path.exists() {
        match load_share_state(&share_path) {
            Ok(saved) => {
                if invoke_display_change(|| restore_saved_share_state(&saved)) {
                    let _ = fs::remove_file(&share_path);
                    update_tray_visuals();
                }
            }
            Err(e) => {
                if confirm_msg(&format!(
                    "Saved pre-share layout could not be read ({e}).\nForget it so Share Mode can start fresh?"
                )) {
                    let _ = fs::remove_file(&share_path);
                    update_tray_visuals();
                }
            }
        }
        return;
    }

    let share_cfg = APP.with(|c| c.borrow().as_ref().map(|s| s.cfg.share.clone()).unwrap());
    let Ok(monitors) = list_monitors() else {
        show_msg("Could not query connected displays.", true);
        return;
    };

    let target = if share_cfg.target_pattern.is_empty()
        || share_cfg.target_pattern.eq_ignore_ascii_case("PRIMARY")
    {
        monitors.iter().find(|m| m.primary).or_else(|| monitors.first())
    } else {
        monitors
            .iter()
            .find(|m| wildcard_match(&m.name, &share_cfg.target_pattern))
            .or_else(|| monitors.iter().find(|m| m.primary))
    };

    let Some(target) = target.cloned() else {
        show_msg("No display found for Share Mode.", true);
        return;
    };

    let Ok(saved) = capture_saved_share_state() else {
        show_msg("Failed to snapshot current layout before Share Mode.", true);
        return;
    };
    if let Err(e) = save_share_state(&share_path, &saved) {
        show_msg(&e, true);
        return;
    }

    let kept = invoke_display_change(|| {
        if !target.active {
            let mut want = HashMap::new();
            want.insert(
                target.key.clone(),
                WantMonitor {
                    on: true,
                    res: Some((share_cfg.width, share_cfg.height)),
                    hz: None,
                    rotation: None,
                    pos: None,
                },
            );
            let plan = plan_changes(&monitors, &want, None);
            apply_plan(&plan)?;
        } else {
            set_resolutions(&[(target.key.clone(), share_cfg.width, share_cfg.height)])?;
        }
        std::thread::sleep(std::time::Duration::from_millis(600));
        // Re-query to get active source_id after resolution change
        if let Ok(updated) = list_monitors() {
            if let Some(m) = updated.iter().find(|m| m.key == target.key && m.active) {
                let adapter = LUID {
                    LowPart: m.key.adapter_low,
                    HighPart: m.key.adapter_high,
                };
                let _ = set_dpi_scale(adapter, m.source_id, share_cfg.scale_percent);
            }
        }
        Ok(())
    });

    if !kept {
        let _ = fs::remove_file(&share_path);
    }
    update_tray_visuals();
}

fn save_current_layout_as_preset() {
    let Ok(monitors) = list_monitors() else {
        return;
    };
    let active: Vec<_> = monitors.into_iter().filter(|m| m.active).collect();
    if active.is_empty() {
        return;
    }
    let active_names: Vec<String> = active.iter().map(|m| m.name.clone()).collect();
    let layout: Vec<SavedMonitorLayout> = active
        .iter()
        .map(|m| SavedMonitorLayout {
            name: m.name.clone(),
            width: m.width,
            height: m.height,
            pos_x: m.pos_x,
            pos_y: m.pos_y,
            rotation: m.rotation,
            refresh_hz: m.refresh_hz,
            scale_percent: m.scale_percent,
            primary: m.primary,
        })
        .collect();

    APP.with(|cell| {
        let mut b = cell.borrow_mut();
        if let Some(st) = b.as_mut() {
            let short_parts: Vec<&str> = active_names
                .iter()
                .map(|n| n.split_whitespace().next().unwrap_or(n.as_str()))
                .collect();
            let label = if short_parts.len() == 1 {
                short_parts[0].to_string()
            } else {
                format!("{} + {}", short_parts[0], short_parts.len() - 1)
            };
            let note = active_names.join(" + ");
            st.cfg.presets.push(Preset {
                label: label.clone(),
                note: note.clone(),
                glyph: 0xE7F4,
                patterns: active_names,
                layout,
            });
            if let Err(e) = save_config(&st.cfg) {
                show_msg(&e, true);
            } else {
                show_msg(
                    &format!(
                        "Saved '{label}' ({note}) with exact monitor order, positions, orientation, Hz & DPI!\n\nSaved to:\n{}",
                        config_path().display()
                    ),
                    false,
                );
            }
        }
    });
}

fn build_main_pie_items() -> Vec<PieItem> {
    let monitors = list_monitors().unwrap_or_default();
    let sharing = share_file_path().exists();
    let cfg = APP.with(|c| c.borrow().as_ref().map(|s| s.cfg.clone()).unwrap_or_default());

    let mut items = Vec::new();
    items.push(PieItem {
        glyph: '\u{E72D}',
        title: if sharing { "Stop".into() } else { "Share".into() },
        sub: if sharing {
            "restore setup".into()
        } else {
            format!("{}p, {}%", cfg.share.height, cfg.share.scale_percent)
        },
        action: PieAction::ToggleShare,
    });

    for (i, p) in cfg.presets.iter().enumerate() {
        let active = is_preset_active(&monitors, &p.patterns);
        items.push(PieItem {
            glyph: char::from_u32(p.glyph).unwrap_or('\u{E7F4}'),
            title: if active {
                format!("{} ✓", p.label)
            } else {
                p.label.clone()
            },
            sub: p.note.clone(),
            action: PieAction::ApplyPreset(i),
        });
    }

    items.push(PieItem {
        glyph: '\u{E734}',
        title: "Main".into(),
        sub: "main screen".into(),
        action: PieAction::ShowMainMenu,
    });
    items.push(PieItem {
        glyph: '\u{E713}',
        title: "Panel".into(),
        sub: "open panel".into(),
        action: PieAction::OpenPanel,
    });
    items
}

fn build_primary_pie_items() -> Vec<PieItem> {
    let monitors = list_monitors().unwrap_or_default();
    let mut items: Vec<PieItem> = monitors
        .into_iter()
        .filter(|m| m.active)
        .map(|m| {
            let short = m.name.split_whitespace().next().unwrap_or(&m.name).to_string();
            PieItem {
                glyph: if m.primary { '\u{E735}' } else { '\u{E7F4}' },
                title: short,
                sub: if m.primary { "main now".into() } else { "make main".into() },
                action: PieAction::SetPrimary(m.key),
            }
        })
        .collect();
    items.push(PieItem {
        glyph: '\u{E72B}',
        title: "Back".into(),
        sub: "main menu".into(),
        action: PieAction::BackToMain,
    });
    items
}

fn current_hold_vks() -> Vec<i32> {
    let hk = APP.with(|c| c.borrow().as_ref().map(|s| s.cfg.hotkey.clone()).unwrap_or_default());
    let mut vks = Vec::new();
    for m in &hk.modifiers {
        match m.to_ascii_lowercase().as_str() {
            "ctrl" | "control" => vks.push(0x11),
            "alt" => vks.push(0x12),
            "shift" => vks.push(0x10),
            "win" | "super" => vks.push(0x5B),
            _ => {}
        }
    }
    vks.push(parse_hotkey_vk(&hk.key) as i32);
    vks
}

fn open_pie_menu(hold_mode: bool) {
    close_panel();
    let items = build_main_pie_items();
    let vks = current_hold_vks();
    let _ = show_pie(items, hold_mode, vks, Box::new(handle_pie_action));
}

fn handle_pie_action(action: PieAction) {
    match action {
        PieAction::ToggleShare => toggle_share_mode(),
        PieAction::ApplyPreset(idx) => {
            let preset = APP.with(|c| c.borrow().as_ref().and_then(|s| s.cfg.presets.get(idx).cloned()));
            let Some(preset) = preset else { return };
            if !preset.layout.is_empty() {
                let layout = preset.layout.clone();
                let _ = invoke_display_change(|| apply_saved_layout(&layout));
                return;
            }
            let Ok(monitors) = list_monitors() else { return };
            let mut want = HashMap::new();
            for m in &monitors {
                let on = monitor_matches_patterns(m, &preset.patterns);
                let res = if on && !m.active {
                    Some((m.native_width, m.native_height))
                } else {
                    None
                };
                want.insert(m.key.clone(), WantMonitor { on, res, hz: None, rotation: None, pos: None });
            }
            let plan = plan_changes(&monitors, &want, None);
            if !plan.valid {
                show_msg(&format!("No connected screen matches preset '{}'.", preset.label), true);
                return;
            }
            if plan.changed {
                let _ = invoke_display_change(|| apply_plan(&plan));
            }
        }
        PieAction::ShowMainMenu => {
            let items = build_primary_pie_items();
            let _ = show_pie(items, false, vec![], Box::new(handle_pie_action));
        }
        PieAction::BackToMain => {
            open_pie_menu(false);
        }
        PieAction::SetPrimary(key) => {
            let Ok(monitors) = list_monitors() else { return };
            let mut want = HashMap::new();
            for m in &monitors {
                want.insert(m.key.clone(), WantMonitor { on: m.active, res: None, hz: None, rotation: None, pos: None });
            }
            let plan = plan_changes(&monitors, &want, Some(&key));
            if plan.changed {
                let _ = invoke_display_change(|| apply_plan(&plan));
            }
        }
        PieAction::OpenPanel => open_flyout_panel(),
    }
}

fn open_flyout_panel() {
    close_pie();
    let Ok(monitors) = list_monitors() else {
        show_msg("Could not read displays.", true);
        return;
    };
    let (hk_label, share_label) = APP.with(|c| {
        let b = c.borrow();
        let cfg = b.as_ref().map(|s| &s.cfg);
        let hk = cfg.map(|x| hotkey_display_label(&x.hotkey)).unwrap_or_else(|| "Ctrl+Alt+D".into());
        let sharing = share_file_path().exists();
        let sl = if sharing {
            "Stop Sharing · Restore Setup".into()
        } else if let Some(x) = cfg {
            format!("Share Mode · {}×{} @ {}%", x.share.width, x.share.height, x.share.scale_percent)
        } else {
            "Share Mode · 1920×1080 @ 100%".into()
        };
        (hk, sl)
    });
    let sharing = share_file_path().exists();

    let _ = show_panel(
        monitors.clone(),
        hk_label,
        sharing,
        share_label,
        Box::new(move |act| match act {
            PanelAction::Apply { want, primary } => {
                let plan = plan_changes(&monitors, &want, primary.as_ref());
                if plan.valid && plan.changed {
                    let _ = invoke_display_change(|| apply_plan(&plan));
                }
            }
            PanelAction::ToggleShare => toggle_share_mode(),
            PanelAction::SavePreset => save_current_layout_as_preset(),
            PanelAction::SleepDisplays => sleep_monitors(),
        }),
    );
    trim_working_set();
}

fn trim_working_set() {
    unsafe {
        let _ = EmptyWorkingSet(GetCurrentProcess());
    }
}

fn register_configured_hotkey(hwnd: HWND, cfg: &AppConfig) -> bool {
    unsafe {
        let _ = UnregisterHotKey(Some(hwnd), HOTKEY_ID);
        let mods = HOT_KEY_MODIFIERS(parse_hotkey_mods(&cfg.hotkey.modifiers));
        let vk = parse_hotkey_vk(&cfg.hotkey.key);
        RegisterHotKey(Some(hwnd), HOTKEY_ID, mods, vk).is_ok()
    }
}

fn show_tray_context_menu(hwnd: HWND) {
    unsafe {
        let Ok(menu) = CreatePopupMenu() else { return };
        let sharing = share_file_path().exists();
        let autostart = is_autostart_enabled();

        let _ = AppendMenuW(menu, MF_STRING, CMD_OPEN_PANEL, w!("Open Panel"));
        let _ = AppendMenuW(menu, MF_STRING, CMD_OPEN_PIE, w!("Open Pie Menu"));
        let share_txt = if sharing { w!("Stop Share Mode") } else { w!("Start Share Mode") };
        let _ = AppendMenuW(menu, MF_STRING, CMD_TOGGLE_SHARE, share_txt);
        let _ = AppendMenuW(menu, MF_STRING, CMD_SLEEP_DISPLAYS, w!("Sleep Displays"));
        let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
        let _ = AppendMenuW(
            menu,
            MF_STRING | if autostart { MF_CHECKED } else { MF_UNCHECKED },
            CMD_AUTOSTART,
            w!("Start with Windows"),
        );
        let _ = AppendMenuW(menu, MF_STRING, CMD_OPEN_CONFIG, w!("Edit config.json"));
        let _ = AppendMenuW(menu, MF_STRING, CMD_OPEN_DATA_DIR, w!("Open Data Folder"));
        let _ = AppendMenuW(menu, MF_STRING, CMD_RELOAD_CONFIG, w!("Reload Config"));
        let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
        let _ = AppendMenuW(menu, MF_STRING, CMD_EXIT, w!("Exit"));

        let mut pt = POINT::default();
        let _ = GetCursorPos(&mut pt);
        let _ = SetForegroundWindow(hwnd);
        let _ = TrackPopupMenu(menu, TPM_LEFTALIGN | TPM_BOTTOMALIGN, pt.x, pt.y, Some(0), hwnd, None);
        let _ = DestroyMenu(menu);
    }
}

unsafe extern "system" fn main_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_HOTKEY if wparam.0 as i32 == HOTKEY_ID => {
            open_pie_menu(true);
            LRESULT(0)
        }
        WM_TRAY => {
            let ev = (lparam.0 & 0xFFFF) as u32;
            if ev == WM_LBUTTONUP {
                open_flyout_panel();
            } else if ev == WM_RBUTTONUP {
                show_tray_context_menu(hwnd);
            }
            LRESULT(0)
        }
        WM_COMMAND => {
            let cmd = wparam.0 & 0xFFFF;
            match cmd {
                CMD_OPEN_PANEL => open_flyout_panel(),
                CMD_OPEN_PIE => open_pie_menu(false),
                CMD_TOGGLE_SHARE => toggle_share_mode(),
                CMD_SLEEP_DISPLAYS => sleep_monitors(),
                CMD_AUTOSTART => {
                    let next = !is_autostart_enabled();
                    if let Err(e) = set_autostart(next) {
                        show_msg(&e, true);
                    }
                }
                CMD_OPEN_CONFIG => {
                    let p = to_wide(&config_path().display().to_string());
                    let _ = ShellExecuteW(None, w!("open"), PCWSTR(p.as_ptr()), None, None, SW_SHOWNORMAL);
                }
                CMD_OPEN_DATA_DIR => {
                    let p = to_wide(&data_dir().display().to_string());
                    let _ = ShellExecuteW(None, w!("open"), PCWSTR(p.as_ptr()), None, None, SW_SHOWNORMAL);
                }
                CMD_RELOAD_CONFIG => {
                    let cfg = load_or_create_config();
                    let ok = register_configured_hotkey(hwnd, &cfg);
                    APP.with(|cell| {
                        if let Some(s) = cell.borrow_mut().as_mut() {
                            s.cfg = cfg;
                        }
                    });
                    update_tray_visuals();
                    if !ok {
                        show_msg("Config reloaded, but the configured hotkey is in use by another app.", true);
                    }
                }
                CMD_EXIT => {
                    close_pie();
                    close_panel();
                    PostQuitMessage(0);
                }
                _ => {}
            }
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

fn current_working_set_kb() -> usize {
    unsafe {
        let mut pmc = PROCESS_MEMORY_COUNTERS {
            cb: std::mem::size_of::<PROCESS_MEMORY_COUNTERS>() as u32,
            ..Default::default()
        };
        if GetProcessMemoryInfo(GetCurrentProcess(), &mut pmc, pmc.cb).is_ok() {
            pmc.WorkingSetSize / 1024
        } else {
            0
        }
    }
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let bench_idle = args.iter().any(|a| a == "--bench-idle");

    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);

        let mutex_name = if bench_idle {
            w!("FlickDisplayBenchProbe")
        } else {
            w!("FlickDisplaySingleInstance")
        };
        let _mutex = CreateMutexW(None, false, mutex_name);
        if GetLastError() == ERROR_ALREADY_EXISTS {
            CoUninitialize();
            return;
        }

        let cfg = load_or_create_config();
        let hinst = GetModuleHandleW(None).unwrap();
        let wc = WNDCLASSW {
            lpfnWndProc: Some(main_wnd_proc),
            hInstance: hinst.into(),
            lpszClassName: w!("FlickDisplayMsgClass"),
            ..Default::default()
        };
        RegisterClassW(&wc);

        let hwnd = CreateWindowExW(
            Default::default(),
            w!("FlickDisplayMsgClass"),
            w!("FlickDisplay"),
            WS_OVERLAPPED,
            0,
            0,
            0,
            0,
            Some(HWND_MESSAGE),
            None,
            Some(hinst.into()),
            None,
        )
        .unwrap();

        let sharing = share_file_path().exists();
        let icon = create_tray_icon(sharing);
        let tip_str = format!("FlickDisplay · {}", hotkey_display_label(&cfg.hotkey));
        let mut nid = NOTIFYICONDATAW {
            cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: hwnd,
            uID: 1,
            uFlags: NIF_ICON | NIF_MESSAGE | NIF_TIP,
            uCallbackMessage: WM_TRAY,
            hIcon: icon,
            ..Default::default()
        };
        let tip_w: Vec<u16> = tip_str.encode_utf16().take(127).collect();
        nid.szTip[..tip_w.len()].copy_from_slice(&tip_w);
        if !bench_idle {
            let _ = Shell_NotifyIconW(NIM_ADD, &nid);
        }

        let hk_ok = if bench_idle {
            true
        } else {
            register_configured_hotkey(hwnd, &cfg)
        };

        APP.with(|cell| {
            *cell.borrow_mut() = Some(AppState {
                hwnd,
                cfg,
                busy: false,
                tray_icon: icon,
            });
        });

        if bench_idle {
            // Trim unused startup pages, then measure real idle working set
            trim_working_set();
            let kb = current_working_set_kb();
            let _ = fs::write(
                config::app_dir().join("idle-mem.txt"),
                format!("{:.2} MB ({} KB)\n", kb as f64 / 1024.0, kb),
            );
            let _ = DestroyIcon(icon);
            let _ = DestroyWindow(hwnd);
            CoUninitialize();
            return;
        }
        trim_working_set();

        if !hk_ok {
            show_msg(
                "FlickDisplay started, but its hotkey is already used by another app.\nChange it in config.json and click Reload Config.",
                false,
            );
        }

        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).0 > 0 {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }

        let _ = UnregisterHotKey(Some(hwnd), HOTKEY_ID);
        let _ = Shell_NotifyIconW(NIM_DELETE, &nid);
        APP.with(|cell| {
            if let Some(s) = cell.borrow_mut().take() {
                if !s.tray_icon.is_invalid() {
                    let _ = DestroyIcon(s.tray_icon);
                }
            }
        });
        let _ = DestroyWindow(hwnd);
        CoUninitialize();
    }
}
