use crate::display::{
    next_rotation, plan_changes, res_choices, snap_monitor_rects, supported_refresh_rates,
    DisplayKey, MonitorInfo, WantMonitor,
};
use std::cell::RefCell;
use std::collections::HashMap;
use std::time::Instant;
use windows::core::w;
use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, POINT, RECT, SIZE, WPARAM};
use windows::Win32::Graphics::Direct2D::Common::{
    D2D1_ALPHA_MODE_PREMULTIPLIED, D2D1_COLOR_F, D2D1_PIXEL_FORMAT, D2D_RECT_F,
};
use windows_numerics::Vector2 as D2D_POINT_2F;
use windows::Win32::Graphics::Direct2D::{
    D2D1CreateFactory, ID2D1DCRenderTarget, ID2D1Factory, D2D1_ELLIPSE,
    D2D1_FACTORY_TYPE_SINGLE_THREADED, D2D1_RENDER_TARGET_PROPERTIES,
    D2D1_RENDER_TARGET_TYPE_DEFAULT, D2D1_ROUNDED_RECT,
};
use windows::Win32::Graphics::DirectWrite::{
    DWriteCreateFactory, IDWriteFactory, IDWriteTextFormat, DWRITE_FACTORY_TYPE_SHARED,
    DWRITE_FONT_STRETCH_NORMAL, DWRITE_FONT_STYLE_NORMAL, DWRITE_FONT_WEIGHT_NORMAL,
    DWRITE_FONT_WEIGHT_SEMI_BOLD, DWRITE_PARAGRAPH_ALIGNMENT_CENTER,
    DWRITE_TEXT_ALIGNMENT_CENTER, DWRITE_TEXT_ALIGNMENT_LEADING,
};
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;
use windows::Win32::Graphics::Gdi::{
    CreateCompatibleDC, CreateDIBSection, DeleteDC, DeleteObject, GetDC, GetMonitorInfoW,
    MonitorFromPoint, ReleaseDC, SelectObject, AC_SRC_ALPHA, AC_SRC_OVER, BITMAPINFO,
    BITMAPINFOHEADER, BI_RGB, BLENDFUNCTION, DIB_RGB_COLORS, MONITORINFO, MONITOR_DEFAULTTOPRIMARY,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};
use windows::Win32::UI::Input::KeyboardAndMouse::{ReleaseCapture, SetCapture};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, LoadCursorW, RegisterClassW,
    SetForegroundWindow, ShowWindow, UpdateLayeredWindow, CS_HREDRAW, CS_VREDRAW, IDC_ARROW,
    SW_SHOW, ULW_ALPHA, WM_ACTIVATE, WM_KEYDOWN, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEMOVE,
    WM_NCDESTROY, WNDCLASSW, WS_EX_LAYERED, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP,
};

#[derive(Debug, Clone)]
pub enum PanelAction {
    Apply {
        want: HashMap<DisplayKey, WantMonitor>,
        primary: Option<DisplayKey>,
    },
    ToggleShare,
    SavePreset,
    SleepDisplays,
}

#[derive(Debug, Clone)]
enum HitTarget {
    CanvasMonitor(DisplayKey),
    ToggleSwitch(DisplayKey),
    MakePrimary(DisplayKey),
    RotateBtn(DisplayKey),
    ResChip(DisplayKey, u32, u32),
    HzChip(DisplayKey, u32),
    ApplyBtn,
    ShareBtn,
    SavePresetBtn,
    SleepBtn,
}

#[derive(Debug, Clone)]
struct HitZone {
    rect: D2D_RECT_F,
    target: HitTarget,
}

const PANEL_W: f32 = 380.0;
const CANVAS_H: f32 = 122.0;

struct DragState {
    key: DisplayKey,
    start_mouse_x: f32,
    start_mouse_y: f32,
    orig_pos_x: i32,
    orig_pos_y: i32,
    scale_px_per_virt: f32,
}

struct PanelState {
    hwnd: HWND,
    monitors: Vec<MonitorInfo>,
    want: HashMap<DisplayKey, WantMonitor>,
    want_primary: Option<DisplayKey>,
    hz_cache: HashMap<(DisplayKey, u32, u32), Vec<u32>>,
    hotkey_label: String,
    sharing: bool,
    share_label: String,
    w_px: i32,
    h_px: i32,
    x_px: i32,
    y_px: i32,
    s: f32,
    hits: Vec<HitZone>,
    hover_idx: Option<usize>,
    canvas_scale: f32,
    drag: Option<DragState>,
    last_drag_draw: Instant,
    d2d: ID2D1Factory,
    title_fmt: IDWriteTextFormat,
    name_fmt: IDWriteTextFormat,
    sub_fmt: IDWriteTextFormat,
    chip_fmt: IDWriteTextFormat,
    btn_fmt: IDWriteTextFormat,
    box_fmt: IDWriteTextFormat,
    on_action: Box<dyn FnMut(PanelAction)>,
}

thread_local! {
    static ACTIVE_PANEL: RefCell<Option<PanelState>> = const { RefCell::new(None) };
    static PANEL_REG: RefCell<bool> = const { RefCell::new(false) };
}

pub fn close_panel() {
    let hwnd = ACTIVE_PANEL.with(|cell| cell.borrow().as_ref().map(|s| s.hwnd));
    if let Some(h) = hwnd {
        unsafe {
            let _ = DestroyWindow(h);
        }
    }
    ACTIVE_PANEL.with(|cell| {
        *cell.borrow_mut() = None;
    });
}

fn cached_hz<'a>(
    hz_cache: &'a mut HashMap<(DisplayKey, u32, u32), Vec<u32>>,
    m: &MonitorInfo,
    w: u32,
    h: u32,
) -> &'a [u32] {
    hz_cache
        .entry((m.key.clone(), w, h))
        .or_insert_with(|| {
            if m.active {
                supported_refresh_rates(&m.gdi_name, w, h)
            } else {
                Vec::new()
            }
        })
        .as_slice()
}

fn calc_panel_height_dip(
    monitors: &[MonitorInfo],
    want: &HashMap<DisplayKey, WantMonitor>,
    hz_cache: &mut HashMap<(DisplayKey, u32, u32), Vec<u32>>,
) -> f32 {
    let mut h = 58.0 + CANVAS_H + 12.0; // header + drag-to-arrange mini-canvas
    for m in monitors {
        let on = want.get(&m.key).map(|w| w.on).unwrap_or(m.active);
        if on {
            let (rw, rh) = want
                .get(&m.key)
                .and_then(|w| w.res)
                .unwrap_or((m.width, m.height));
            let has_hz = cached_hz(hz_cache, m, rw, rh).len() > 1;
            h += if has_hz { 126.0 } else { 96.0 };
        } else {
            h += 58.0;
        }
    }
    h += 136.0; // Apply + Share + footer row + bottom padding
    h
}

pub fn show_panel(
    monitors: Vec<MonitorInfo>,
    hotkey_label: String,
    sharing: bool,
    share_label: String,
    on_action: Box<dyn FnMut(PanelAction)>,
) -> Result<(), String> {
    close_panel();

    let mut want = HashMap::new();
    let mut want_primary = None;
    for m in &monitors {
        if m.primary {
            want_primary = Some(m.key.clone());
        }
        want.insert(
            m.key.clone(),
            WantMonitor {
                on: m.active,
                res: Some((m.width, m.height)),
                hz: if m.active { Some(m.refresh_hz) } else { None },
                rotation: if m.active { Some(m.rotation) } else { None },
                pos: if m.active { Some((m.pos_x, m.pos_y)) } else { None },
            },
        );
    }

    unsafe {
        let hinst = GetModuleHandleW(None).map_err(|e| e.to_string())?;
        PANEL_REG.with(|reg| {
            if !*reg.borrow() {
                let wc = WNDCLASSW {
                    style: CS_HREDRAW | CS_VREDRAW,
                    lpfnWndProc: Some(panel_wnd_proc),
                    hInstance: hinst.into(),
                    hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
                    lpszClassName: w!("FlickDisplayPanelClass"),
                    ..Default::default()
                };
                RegisterClassW(&wc);
                *reg.borrow_mut() = true;
            }
        });

        let hmon = MonitorFromPoint(POINT { x: 0, y: 0 }, MONITOR_DEFAULTTOPRIMARY);
        let mut mi = MONITORINFO {
            cbSize: std::mem::size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        let _ = GetMonitorInfoW(hmon, &mut mi);
        let work = mi.rcWork;

        let mut dpi_x = 96u32;
        let mut dpi_y = 96u32;
        let _ = GetDpiForMonitor(hmon, MDT_EFFECTIVE_DPI, &mut dpi_x, &mut dpi_y);
        let s = (dpi_x as f32 / 96.0).max(1.0);

        let mut hz_cache = HashMap::new();
        let h_dip = calc_panel_height_dip(&monitors, &want, &mut hz_cache);
        let w_px = (PANEL_W * s).round() as i32;
        let h_px = (h_dip * s).round() as i32;
        let margin = (12.0 * s).round() as i32;
        let x_px = (work.right - w_px - margin).max(work.left);
        let y_px = (work.bottom - h_px - margin).max(work.top);

        let d2d: ID2D1Factory =
            D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None).map_err(|e| e.to_string())?;
        let dwrite: IDWriteFactory =
            DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED).map_err(|e| e.to_string())?;

        let title_fmt = dwrite.CreateTextFormat(w!("Segoe UI"), None, DWRITE_FONT_WEIGHT_SEMI_BOLD, DWRITE_FONT_STYLE_NORMAL, DWRITE_FONT_STRETCH_NORMAL, 15.0 * s, w!("en-us")).map_err(|e| e.to_string())?;
        let name_fmt = dwrite.CreateTextFormat(w!("Segoe UI"), None, DWRITE_FONT_WEIGHT_SEMI_BOLD, DWRITE_FONT_STYLE_NORMAL, DWRITE_FONT_STRETCH_NORMAL, 13.5 * s, w!("en-us")).map_err(|e| e.to_string())?;
        let _ = name_fmt.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_LEADING);
        let sub_fmt = dwrite.CreateTextFormat(w!("Segoe UI"), None, DWRITE_FONT_WEIGHT_NORMAL, DWRITE_FONT_STYLE_NORMAL, DWRITE_FONT_STRETCH_NORMAL, 11.5 * s, w!("en-us")).map_err(|e| e.to_string())?;
        let chip_fmt = dwrite.CreateTextFormat(w!("Segoe UI"), None, DWRITE_FONT_WEIGHT_SEMI_BOLD, DWRITE_FONT_STYLE_NORMAL, DWRITE_FONT_STRETCH_NORMAL, 11.5 * s, w!("en-us")).map_err(|e| e.to_string())?;
        let _ = chip_fmt.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_CENTER);
        let _ = chip_fmt.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER);
        let btn_fmt = dwrite.CreateTextFormat(w!("Segoe UI"), None, DWRITE_FONT_WEIGHT_SEMI_BOLD, DWRITE_FONT_STYLE_NORMAL, DWRITE_FONT_STRETCH_NORMAL, 13.0 * s, w!("en-us")).map_err(|e| e.to_string())?;
        let _ = btn_fmt.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_CENTER);
        let _ = btn_fmt.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER);
        let box_fmt = dwrite.CreateTextFormat(w!("Segoe UI"), None, DWRITE_FONT_WEIGHT_SEMI_BOLD, DWRITE_FONT_STYLE_NORMAL, DWRITE_FONT_STRETCH_NORMAL, 14.0 * s, w!("en-us")).map_err(|e| e.to_string())?;
        let _ = box_fmt.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_CENTER);
        let _ = box_fmt.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER);

        let hwnd = CreateWindowExW(
            WS_EX_LAYERED | WS_EX_TOPMOST | WS_EX_TOOLWINDOW,
            w!("FlickDisplayPanelClass"),
            w!("FlickDisplay"),
            WS_POPUP,
            x_px,
            y_px,
            w_px,
            h_px,
            None,
            None,
            Some(hinst.into()),
            None,
        )
        .map_err(|e| e.to_string())?;

        ACTIVE_PANEL.with(|cell| {
            *cell.borrow_mut() = Some(PanelState {
                hwnd,
                monitors,
                want,
                want_primary,
                hz_cache,
                hotkey_label,
                sharing,
                share_label,
                w_px,
                h_px,
                x_px,
                y_px,
                s,
                hits: Vec::new(),
                hover_idx: None,
                canvas_scale: 0.03,
                drag: None,
                last_drag_draw: Instant::now(),
                d2d,
                title_fmt,
                name_fmt,
                sub_fmt,
                chip_fmt,
                btn_fmt,
                box_fmt,
                on_action,
            });
        });

        render_panel();
        let _ = ShowWindow(hwnd, SW_SHOW);
        let _ = SetForegroundWindow(hwnd);
    }
    Ok(())
}

fn c(r: u8, g: u8, b: u8, a: f32) -> D2D1_COLOR_F {
    D2D1_COLOR_F {
        r: r as f32 / 255.0,
        g: g as f32 / 255.0,
        b: b as f32 / 255.0,
        a,
    }
}

fn hit_rect(r: D2D_RECT_F, x: f32, y: f32) -> bool {
    x >= r.left && x <= r.right && y >= r.top && y <= r.bottom
}

fn render_panel() {
    ACTIVE_PANEL.with(|cell| {
        let mut borrow = cell.borrow_mut();
        let Some(st) = borrow.as_mut() else {
            return;
        };

        let s = st.s;
        let h_dip = calc_panel_height_dip(&st.monitors, &st.want, &mut st.hz_cache);
        let new_h_px = (h_dip * s).round() as i32;
        if new_h_px != st.h_px {
            // Anchor bottom edge above taskbar
            st.y_px += st.h_px - new_h_px;
            st.h_px = new_h_px;
        }
        let w = st.w_px;
        let h = st.h_px;

        let plan = plan_changes(&st.monitors, &st.want, st.want_primary.as_ref());
        let effective_primary = plan
            .new_primary
            .clone()
            .or_else(|| st.monitors.iter().find(|m| m.primary && st.want.get(&m.key).map(|x| x.on).unwrap_or(false)).map(|m| m.key.clone()))
            .or_else(|| st.want_primary.clone());

        st.hits.clear();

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
            let Ok(hbmp) = CreateDIBSection(Some(screen_dc), &bmi, DIB_RGB_COLORS, &mut bits_ptr, None, 0) else {
                let _ = DeleteDC(mem_dc);
                ReleaseDC(None, screen_dc);
                return;
            };
            let old = SelectObject(mem_dc, hbmp.into());

            let rt_props = D2D1_RENDER_TARGET_PROPERTIES {
                r#type: D2D1_RENDER_TARGET_TYPE_DEFAULT,
                pixelFormat: D2D1_PIXEL_FORMAT {
                    format: DXGI_FORMAT_B8G8R8A8_UNORM,
                    alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
                },
                dpiX: 96.0,
                dpiY: 96.0,
                ..Default::default()
            };
            let Ok(rt): Result<ID2D1DCRenderTarget, _> = st.d2d.CreateDCRenderTarget(&rt_props) else {
                SelectObject(mem_dc, old);
                let _ = DeleteObject(hbmp.into());
                let _ = DeleteDC(mem_dc);
                ReleaseDC(None, screen_dc);
                return;
            };
            let rc = RECT { left: 0, top: 0, right: w, bottom: h };
            if rt.BindDC(mem_dc, &rc).is_err() {
                SelectObject(mem_dc, old);
                let _ = DeleteObject(hbmp.into());
                let _ = DeleteDC(mem_dc);
                ReleaseDC(None, screen_dc);
                return;
            }

            let title_fmt = st.title_fmt.clone();
            let name_fmt = st.name_fmt.clone();
            let sub_fmt = st.sub_fmt.clone();
            let chip_fmt = st.chip_fmt.clone();
            let btn_fmt = st.btn_fmt.clone();
            let box_fmt = st.box_fmt.clone();

            rt.BeginDraw();
            rt.Clear(Some(&c(0, 0, 0, 0.0)));

            // Outer frosted dark panel card
            let panel_rr = D2D1_ROUNDED_RECT {
                rect: D2D_RECT_F {
                    left: 1.0 * s,
                    top: 1.0 * s,
                    right: (PANEL_W - 1.0) * s,
                    bottom: (h_dip - 1.0) * s,
                },
                radiusX: 14.0 * s,
                radiusY: 14.0 * s,
            };
            let bg = rt.CreateSolidColorBrush(&c(28, 30, 36, 0.96), None).unwrap();
            let border = rt.CreateSolidColorBrush(&c(255, 255, 255, 0.14), None).unwrap();
            let div_brush = rt.CreateSolidColorBrush(&c(255, 255, 255, 0.08), None).unwrap();
            let white = rt.CreateSolidColorBrush(&c(244, 244, 247, 1.0), None).unwrap();
            let muted = rt.CreateSolidColorBrush(&c(156, 162, 174, 1.0), None).unwrap();
            let dark = rt.CreateSolidColorBrush(&c(14, 16, 20, 1.0), None).unwrap();
            let accent = rt.CreateSolidColorBrush(&c(76, 194, 255, 1.0), None).unwrap();
            let amber = rt.CreateSolidColorBrush(&c(245, 166, 35, 1.0), None).unwrap();
            let chip_bg = rt.CreateSolidColorBrush(&c(46, 49, 58, 1.0), None).unwrap();
            let chip_hover = rt.CreateSolidColorBrush(&c(60, 64, 76, 1.0), None).unwrap();

            rt.FillRoundedRectangle(&panel_rr, &bg);
            rt.DrawRoundedRectangle(&panel_rr, &border, 1.0 * s, None);

            // Header
            let hdr: Vec<u16> = "FlickDisplay".encode_utf16().collect();
            rt.DrawText(&hdr, &title_fmt, &D2D_RECT_F { left: 18.0 * s, top: 16.0 * s, right: 220.0 * s, bottom: 40.0 * s }, &white, windows::Win32::Graphics::Direct2D::D2D1_DRAW_TEXT_OPTIONS_NONE, windows::Win32::Graphics::DirectWrite::DWRITE_MEASURING_MODE_NATURAL);

            let pill_r = D2D_RECT_F { left: (PANEL_W - 104.0) * s, top: 16.0 * s, right: (PANEL_W - 18.0) * s, bottom: 38.0 * s };
            rt.FillRoundedRectangle(&D2D1_ROUNDED_RECT { rect: pill_r, radiusX: 6.0 * s, radiusY: 6.0 * s }, &chip_bg);
            let hk_w: Vec<u16> = st.hotkey_label.encode_utf16().collect();
            rt.DrawText(&hk_w, &chip_fmt, &pill_r, &muted, windows::Win32::Graphics::Direct2D::D2D1_DRAW_TEXT_OPTIONS_NONE, windows::Win32::Graphics::DirectWrite::DWRITE_MEASURING_MODE_NATURAL);

            let mut y = 54.0 * s;

            // ---- Interactive Drag-to-Rearrange Mini-Canvas ----
            let canvas_r = D2D_RECT_F {
                left: 18.0 * s,
                top: y,
                right: (PANEL_W - 18.0) * s,
                bottom: y + CANVAS_H * s,
            };
            let canvas_bg = rt.CreateSolidColorBrush(&c(20, 22, 27, 1.0), None).unwrap();
            let canvas_rr = D2D1_ROUNDED_RECT { rect: canvas_r, radiusX: 10.0 * s, radiusY: 10.0 * s };
            rt.FillRoundedRectangle(&canvas_rr, &canvas_bg);
            rt.DrawRoundedRectangle(&canvas_rr, &div_brush, 1.0 * s, None);

            // Compute active monitor boxes in virtual desktop space
            let mut active_boxes: Vec<(usize, DisplayKey, i32, i32, i32, i32, bool)> = Vec::new();
            for (idx, m) in st.monitors.iter().enumerate() {
                let w_mon = st.want.get(&m.key);
                let is_on = w_mon.map(|x| x.on).unwrap_or(m.active);
                if !is_on {
                    continue;
                }
                let (rw, rh) = w_mon.and_then(|x| x.res).unwrap_or((m.width, m.height));
                let rot = w_mon.and_then(|x| x.rotation).unwrap_or(m.rotation);
                let portrait = (rot % 360) == 90 || (rot % 360) == 270;
                let (bw, bh) = if portrait {
                    (rw.min(rh) as i32, rw.max(rh) as i32)
                } else {
                    (rw.max(rh) as i32, rw.min(rh) as i32)
                };
                let (px, py) = w_mon.and_then(|x| x.pos).unwrap_or((m.pos_x, m.pos_y));
                let is_main = effective_primary.as_ref() == Some(&m.key);
                active_boxes.push((idx + 1, m.key.clone(), px, py, bw.max(640), bh.max(480), is_main));
            }

            if !active_boxes.is_empty() {
                let min_x = active_boxes.iter().map(|b| b.2).min().unwrap_or(0) as f32;
                let min_y = active_boxes.iter().map(|b| b.3).min().unwrap_or(0) as f32;
                let max_x = active_boxes.iter().map(|b| b.2 + b.4).max().unwrap_or(1920) as f32;
                let max_y = active_boxes.iter().map(|b| b.3 + b.5).max().unwrap_or(1080) as f32;
                let span_w = (max_x - min_x).max(1920.0);
                let span_h = (max_y - min_y).max(1080.0);

                let pad = 14.0 * s;
                let avail_w = (canvas_r.right - canvas_r.left) - pad * 2.0;
                let avail_h = (canvas_r.bottom - canvas_r.top) - pad * 2.0 - 12.0 * s;
                let sc = (avail_w / span_w).min(avail_h / span_h);
                st.canvas_scale = sc;

                let draw_w = span_w * sc;
                let draw_h = span_h * sc;
                let ox = canvas_r.left + pad + (avail_w - draw_w) / 2.0;
                let oy = canvas_r.top + pad + (avail_h - draw_h) / 2.0;

                // Draw non-dragged monitors first, then dragged monitor on top
                let dragged_key = st.drag.as_ref().map(|d| d.key.clone());
                let mut ordered = active_boxes.clone();
                ordered.sort_by_key(|b| dragged_key.as_ref() == Some(&b.1));

                for (num, key, bx, by, bw, bh, is_main) in ordered {
                    let r = D2D_RECT_F {
                        left: ox + (bx as f32 - min_x) * sc + 1.0 * s,
                        top: oy + (by as f32 - min_y) * sc + 1.0 * s,
                        right: ox + ((bx + bw) as f32 - min_x) * sc - 1.0 * s,
                        bottom: oy + ((by + bh) as f32 - min_y) * sc - 1.0 * s,
                    };
                    let rr = D2D1_ROUNDED_RECT { rect: r, radiusX: 5.0 * s, radiusY: 5.0 * s };
                    let is_drag = dragged_key.as_ref() == Some(&key);
                    let h_idx = st.hits.len();
                    st.hits.push(HitZone { rect: r, target: HitTarget::CanvasMonitor(key) });

                    let fill = if is_main {
                        &accent
                    } else if is_drag || st.hover_idx == Some(h_idx) {
                        &chip_hover
                    } else {
                        &chip_bg
                    };
                    let fg = if is_main { &dark } else { &white };
                    rt.FillRoundedRectangle(&rr, fill);
                    let stroke = if is_drag { &white } else { &border };
                    rt.DrawRoundedRectangle(&rr, stroke, if is_drag { 1.6 * s } else { 0.8 * s }, None);

                    let num_w: Vec<u16> = format!("{num}").encode_utf16().collect();
                    rt.DrawText(&num_w, &box_fmt, &r, fg, windows::Win32::Graphics::Direct2D::D2D1_DRAW_TEXT_OPTIONS_NONE, windows::Win32::Graphics::DirectWrite::DWRITE_MEASURING_MODE_NATURAL);
                }

                if active_boxes.len() >= 2 {
                    let hint: Vec<u16> = "Drag screens to rearrange · click Apply to save".encode_utf16().collect();
                    let hint_r = D2D_RECT_F {
                        left: canvas_r.left,
                        top: canvas_r.bottom - 18.0 * s,
                        right: canvas_r.right,
                        bottom: canvas_r.bottom - 2.0 * s,
                    };
                    rt.DrawText(&hint, &chip_fmt, &hint_r, &muted, windows::Win32::Graphics::Direct2D::D2D1_DRAW_TEXT_OPTIONS_NONE, windows::Win32::Graphics::DirectWrite::DWRITE_MEASURING_MODE_NATURAL);
                }
            }

            y += (CANVAS_H + 12.0) * s;

            for (m_idx, m) in st.monitors.iter().enumerate() {
                let w_mon = st.want.get(&m.key);
                let is_on = w_mon.map(|x| x.on).unwrap_or(m.active);
                let cur_res = w_mon.and_then(|x| x.res).unwrap_or((m.width, m.height));
                let is_main = effective_primary.as_ref() == Some(&m.key);

                // Divider line
                rt.DrawLine(D2D_POINT_2F { X: 18.0 * s, Y: y }, D2D_POINT_2F { X: (PANEL_W - 18.0) * s, Y: y }, &div_brush, 1.0 * s, None);

                let name_w: Vec<u16> = format!("{} · {}", m_idx + 1, m.name).encode_utf16().collect();
                rt.DrawText(&name_w, &name_fmt, &D2D_RECT_F { left: 18.0 * s, top: y + 10.0 * s, right: 215.0 * s, bottom: y + 30.0 * s }, &white, windows::Win32::Graphics::Direct2D::D2D1_DRAW_TEXT_OPTIONS_NONE, windows::Win32::Graphics::DirectWrite::DWRITE_MEASURING_MODE_NATURAL);

                let status_str = if !is_on {
                    "Off".to_string()
                } else if is_main {
                    format!("On · Primary · {} Hz · {}%", m.refresh_hz, m.scale_percent)
                } else {
                    format!("On · {} Hz · {}%", m.refresh_hz, m.scale_percent)
                };
                let st_w: Vec<u16> = status_str.encode_utf16().collect();
                rt.DrawText(&st_w, &sub_fmt, &D2D_RECT_F { left: 18.0 * s, top: y + 30.0 * s, right: 215.0 * s, bottom: y + 48.0 * s }, &muted, windows::Win32::Graphics::Direct2D::D2D1_DRAW_TEXT_OPTIONS_NONE, windows::Win32::Graphics::DirectWrite::DWRITE_MEASURING_MODE_NATURAL);

                // Rotate (0°/90°/180°/270°) + Make Main buttons (when on)
                if is_on {
                    let cur_rot = w_mon.and_then(|x| x.rotation).unwrap_or(m.rotation);
                    let rot_r = D2D_RECT_F {
                        left: (PANEL_W - 196.0) * s,
                        top: y + 14.0 * s,
                        right: (PANEL_W - 154.0) * s,
                        bottom: y + 38.0 * s,
                    };
                    let r_idx = st.hits.len();
                    st.hits.push(HitZone { rect: rot_r, target: HitTarget::RotateBtn(m.key.clone()) });
                    let rot_changed = cur_rot != m.rotation;
                    let r_fill = if rot_changed { &accent } else if st.hover_idx == Some(r_idx) { &chip_hover } else { &chip_bg };
                    let r_fg = if rot_changed { &dark } else { &white };
                    rt.FillRoundedRectangle(&D2D1_ROUNDED_RECT { rect: rot_r, radiusX: 6.0 * s, radiusY: 6.0 * s }, r_fill);
                    let rt_txt: Vec<u16> = format!("{cur_rot}°").encode_utf16().collect();
                    rt.DrawText(&rt_txt, &chip_fmt, &rot_r, r_fg, windows::Win32::Graphics::Direct2D::D2D1_DRAW_TEXT_OPTIONS_NONE, windows::Win32::Graphics::DirectWrite::DWRITE_MEASURING_MODE_NATURAL);

                    let main_r = D2D_RECT_F {
                        left: (PANEL_W - 148.0) * s,
                        top: y + 14.0 * s,
                        right: (PANEL_W - 70.0) * s,
                        bottom: y + 38.0 * s,
                    };
                    let idx = st.hits.len();
                    st.hits.push(HitZone { rect: main_r, target: HitTarget::MakePrimary(m.key.clone()) });
                    let fill = if is_main { &accent } else if st.hover_idx == Some(idx) { &chip_hover } else { &chip_bg };
                    let fg = if is_main { &dark } else { &white };
                    rt.FillRoundedRectangle(&D2D1_ROUNDED_RECT { rect: main_r, radiusX: 6.0 * s, radiusY: 6.0 * s }, fill);
                    let mt: Vec<u16> = (if is_main { "★ Main" } else { "Make main" }).encode_utf16().collect();
                    rt.DrawText(&mt, &chip_fmt, &main_r, fg, windows::Win32::Graphics::Direct2D::D2D1_DRAW_TEXT_OPTIONS_NONE, windows::Win32::Graphics::DirectWrite::DWRITE_MEASURING_MODE_NATURAL);
                }

                // Pill toggle switch
                let sw_r = D2D_RECT_F {
                    left: (PANEL_W - 60.0) * s,
                    top: y + 15.0 * s,
                    right: (PANEL_W - 18.0) * s,
                    bottom: y + 37.0 * s,
                };
                st.hits.push(HitZone { rect: sw_r, target: HitTarget::ToggleSwitch(m.key.clone()) });
                let sw_rr = D2D1_ROUNDED_RECT { rect: sw_r, radiusX: 11.0 * s, radiusY: 11.0 * s };
                if is_on {
                    rt.FillRoundedRectangle(&sw_rr, &accent);
                    rt.FillEllipse(&D2D1_ELLIPSE { point: D2D_POINT_2F { X: sw_r.right - 11.0 * s, Y: (sw_r.top + sw_r.bottom) / 2.0 }, radiusX: 6.5 * s, radiusY: 6.5 * s }, &dark);
                } else {
                    rt.DrawRoundedRectangle(&sw_rr, &muted, 1.2 * s, None);
                    rt.FillEllipse(&D2D1_ELLIPSE { point: D2D_POINT_2F { X: sw_r.left + 11.0 * s, Y: (sw_r.top + sw_r.bottom) / 2.0 }, radiusX: 6.5 * s, radiusY: 6.5 * s }, &muted);
                }

                // Resolution chips + optional Refresh Rate (Hz) chips
                if is_on {
                    let choices = res_choices(m.native_width, m.native_height);
                    let mut cx = 18.0 * s;
                    let cy = y + 56.0 * s;
                    for (rw, rh) in choices {
                        let chip_r = D2D_RECT_F { left: cx, top: cy, right: cx + 108.0 * s, bottom: cy + 26.0 * s };
                        let idx = st.hits.len();
                        st.hits.push(HitZone { rect: chip_r, target: HitTarget::ResChip(m.key.clone(), rw, rh) });
                        let sel = cur_res == (rw, rh);
                        let fill = if sel { &accent } else if st.hover_idx == Some(idx) { &chip_hover } else { &chip_bg };
                        let fg = if sel { &dark } else { &white };
                        rt.FillRoundedRectangle(&D2D1_ROUNDED_RECT { rect: chip_r, radiusX: 6.0 * s, radiusY: 6.0 * s }, fill);
                        let lbl: Vec<u16> = format!("{rw} × {rh}").encode_utf16().collect();
                        rt.DrawText(&lbl, &chip_fmt, &chip_r, fg, windows::Win32::Graphics::Direct2D::D2D1_DRAW_TEXT_OPTIONS_NONE, windows::Win32::Graphics::DirectWrite::DWRITE_MEASURING_MODE_NATURAL);
                        cx += 116.0 * s;
                    }
                    let rates = cached_hz(&mut st.hz_cache, m, cur_res.0, cur_res.1).to_vec();
                    if rates.len() > 1 {
                        let cur_hz = w_mon.and_then(|x| x.hz).unwrap_or(m.refresh_hz);
                        let mut hx = 18.0 * s;
                        let hy = y + 88.0 * s;
                        for hz in rates {
                            let hr = D2D_RECT_F { left: hx, top: hy, right: hx + 76.0 * s, bottom: hy + 24.0 * s };
                            let idx = st.hits.len();
                            st.hits.push(HitZone { rect: hr, target: HitTarget::HzChip(m.key.clone(), hz) });
                            let sel = cur_hz.abs_diff(hz) <= 1;
                            let fill = if sel { &accent } else if st.hover_idx == Some(idx) { &chip_hover } else { &chip_bg };
                            let fg = if sel { &dark } else { &white };
                            rt.FillRoundedRectangle(&D2D1_ROUNDED_RECT { rect: hr, radiusX: 6.0 * s, radiusY: 6.0 * s }, fill);
                            let hlbl: Vec<u16> = format!("{hz} Hz").encode_utf16().collect();
                            rt.DrawText(&hlbl, &chip_fmt, &hr, fg, windows::Win32::Graphics::Direct2D::D2D1_DRAW_TEXT_OPTIONS_NONE, windows::Win32::Graphics::DirectWrite::DWRITE_MEASURING_MODE_NATURAL);
                            hx += 84.0 * s;
                        }
                        y += 126.0 * s;
                    } else {
                        y += 96.0 * s;
                    }
                } else {
                    y += 58.0 * s;
                }
            }

            // Apply button
            let apply_r = D2D_RECT_F { left: 18.0 * s, top: y + 8.0 * s, right: (PANEL_W - 18.0) * s, bottom: y + 42.0 * s };
            let can_apply = plan.changed && plan.valid;
            if can_apply {
                st.hits.push(HitZone { rect: apply_r, target: HitTarget::ApplyBtn });
            }
            let apply_bg = if can_apply {
                &accent
            } else {
                &chip_bg
            };
            let apply_fg = if can_apply { &dark } else { &muted };
            rt.FillRoundedRectangle(&D2D1_ROUNDED_RECT { rect: apply_r, radiusX: 8.0 * s, radiusY: 8.0 * s }, apply_bg);
            let apply_txt: Vec<u16> = (if !plan.valid {
                "Keep at least one screen on"
            } else if plan.changed {
                "Apply Changes"
            } else {
                "No Pending Changes"
            }).encode_utf16().collect();
            rt.DrawText(&apply_txt, &btn_fmt, &apply_r, apply_fg, windows::Win32::Graphics::Direct2D::D2D1_DRAW_TEXT_OPTIONS_NONE, windows::Win32::Graphics::DirectWrite::DWRITE_MEASURING_MODE_NATURAL);

            // Share Mode button
            let share_r = D2D_RECT_F { left: 18.0 * s, top: y + 50.0 * s, right: (PANEL_W - 18.0) * s, bottom: y + 84.0 * s };
            let s_idx = st.hits.len();
            st.hits.push(HitZone { rect: share_r, target: HitTarget::ShareBtn });
            let share_bg = if st.sharing {
                &amber
            } else if st.hover_idx == Some(s_idx) {
                &chip_hover
            } else {
                &chip_bg
            };
            let share_fg = if st.sharing { &dark } else { &white };
            rt.FillRoundedRectangle(&D2D1_ROUNDED_RECT { rect: share_r, radiusX: 8.0 * s, radiusY: 8.0 * s }, share_bg);
            let share_txt: Vec<u16> = st.share_label.encode_utf16().collect();
            rt.DrawText(&share_txt, &btn_fmt, &share_r, share_fg, windows::Win32::Graphics::Direct2D::D2D1_DRAW_TEXT_OPTIONS_NONE, windows::Win32::Graphics::DirectWrite::DWRITE_MEASURING_MODE_NATURAL);

            // Footer 2-button row: Save Preset | Sleep Displays
            let mid = (PANEL_W / 2.0) * s;
            let save_r = D2D_RECT_F { left: 18.0 * s, top: y + 92.0 * s, right: mid - 4.0 * s, bottom: y + 122.0 * s };
            let p_idx = st.hits.len();
            st.hits.push(HitZone { rect: save_r, target: HitTarget::SavePresetBtn });
            let save_bg = if st.hover_idx == Some(p_idx) { &chip_hover } else { &bg };
            rt.FillRoundedRectangle(&D2D1_ROUNDED_RECT { rect: save_r, radiusX: 8.0 * s, radiusY: 8.0 * s }, save_bg);
            rt.DrawRoundedRectangle(&D2D1_ROUNDED_RECT { rect: save_r, radiusX: 8.0 * s, radiusY: 8.0 * s }, &border, 1.0 * s, None);
            let save_txt: Vec<u16> = "+ Save Preset".encode_utf16().collect();
            rt.DrawText(&save_txt, &chip_fmt, &save_r, &muted, windows::Win32::Graphics::Direct2D::D2D1_DRAW_TEXT_OPTIONS_NONE, windows::Win32::Graphics::DirectWrite::DWRITE_MEASURING_MODE_NATURAL);

            let sleep_r = D2D_RECT_F { left: mid + 4.0 * s, top: y + 92.0 * s, right: (PANEL_W - 18.0) * s, bottom: y + 122.0 * s };
            let sl_idx = st.hits.len();
            st.hits.push(HitZone { rect: sleep_r, target: HitTarget::SleepBtn });
            let sleep_bg = if st.hover_idx == Some(sl_idx) { &chip_hover } else { &bg };
            rt.FillRoundedRectangle(&D2D1_ROUNDED_RECT { rect: sleep_r, radiusX: 8.0 * s, radiusY: 8.0 * s }, sleep_bg);
            rt.DrawRoundedRectangle(&D2D1_ROUNDED_RECT { rect: sleep_r, radiusX: 8.0 * s, radiusY: 8.0 * s }, &border, 1.0 * s, None);
            let sleep_txt: Vec<u16> = "Sleep Displays".encode_utf16().collect();
            rt.DrawText(&sleep_txt, &chip_fmt, &sleep_r, &muted, windows::Win32::Graphics::Direct2D::D2D1_DRAW_TEXT_OPTIONS_NONE, windows::Win32::Graphics::DirectWrite::DWRITE_MEASURING_MODE_NATURAL);

            let _ = rt.EndDraw(None, None);

            let dst = POINT { x: st.x_px, y: st.y_px };
            let src = POINT { x: 0, y: 0 };
            let sz = SIZE { cx: w, cy: h };
            let blend = BLENDFUNCTION {
                BlendOp: AC_SRC_OVER as u8,
                BlendFlags: 0,
                SourceConstantAlpha: 255,
                AlphaFormat: AC_SRC_ALPHA as u8,
            };
            let _ = UpdateLayeredWindow(
                st.hwnd,
                Some(screen_dc),
                Some(&dst),
                Some(&sz),
                Some(mem_dc),
                Some(&src),
                COLORREF(0),
                Some(&blend),
                ULW_ALPHA,
            );

            SelectObject(mem_dc, old);
            let _ = DeleteObject(hbmp.into());
            let _ = DeleteDC(mem_dc);
            ReleaseDC(None, screen_dc);
        }
    });
}

unsafe extern "system" fn panel_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_LBUTTONDOWN => {
            let x = (lparam.0 & 0xFFFF) as i16 as f32;
            let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as f32;
            let started_drag = ACTIVE_PANEL.with(|cell| {
                let mut borrow = cell.borrow_mut();
                let Some(st) = borrow.as_mut() else {
                    return false;
                };
                // Check topmost canvas monitor hit (reverse order so drawn-on-top wins)
                let hit = st.hits.iter().rev().find(|z| hit_rect(z.rect, x, y));
                if let Some(HitZone { target: HitTarget::CanvasMonitor(key), .. }) = hit {
                    let key = key.clone();
                    let active_count = st.monitors.iter().filter(|m| st.want.get(&m.key).map(|w| w.on).unwrap_or(m.active)).count();
                    if active_count >= 2 {
                        let (ox, oy) = st
                            .want
                            .get(&key)
                            .and_then(|w| w.pos)
                            .or_else(|| st.monitors.iter().find(|m| m.key == key).map(|m| (m.pos_x, m.pos_y)))
                            .unwrap_or((0, 0));
                        st.drag = Some(DragState {
                            key,
                            start_mouse_x: x,
                            start_mouse_y: y,
                            orig_pos_x: ox,
                            orig_pos_y: oy,
                            scale_px_per_virt: st.canvas_scale.max(0.005),
                        });
                        return true;
                    }
                }
                false
            });
            if started_drag {
                let _ = SetCapture(hwnd);
                render_panel();
            }
            LRESULT(0)
        }
        WM_MOUSEMOVE => {
            let x = (lparam.0 & 0xFFFF) as i16 as f32;
            let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as f32;
            let changed = ACTIVE_PANEL.with(|cell| {
                let mut borrow = cell.borrow_mut();
                let Some(st) = borrow.as_mut() else {
                    return false;
                };
                if let Some(ref d) = st.drag {
                    let dx_virt = ((x - d.start_mouse_x) / d.scale_px_per_virt).round() as i32;
                    let dy_virt = ((y - d.start_mouse_y) / d.scale_px_per_virt).round() as i32;
                    if let Some(w) = st.want.get_mut(&d.key) {
                        w.pos = Some((d.orig_pos_x + dx_virt, d.orig_pos_y + dy_virt));
                        if st.last_drag_draw.elapsed().as_millis() >= 14 {
                            st.last_drag_draw = Instant::now();
                            return true;
                        }
                    }
                    return false;
                }
                let found = st.hits.iter().position(|z| hit_rect(z.rect, x, y));
                if found != st.hover_idx {
                    st.hover_idx = found;
                    return true;
                }
                false
            });
            if changed {
                render_panel();
            }
            LRESULT(0)
        }
        WM_LBUTTONUP => {
            let x = (lparam.0 & 0xFFFF) as i16 as f32;
            let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as f32;

            // Finish canvas drag with magnetic edge-snapping if dragging
            let was_dragging = ACTIVE_PANEL.with(|cell| {
                let mut borrow = cell.borrow_mut();
                let Some(st) = borrow.as_mut() else {
                    return false;
                };
                let Some(d) = st.drag.take() else {
                    return false;
                };
                let mut active_keys: Vec<DisplayKey> = Vec::new();
                let mut rects: Vec<(i32, i32, i32, i32)> = Vec::new();
                let mut dragged_idx = 0usize;
                let mut primary_idx = 0usize;

                for m in &st.monitors {
                    let w_mon = st.want.get(&m.key);
                    let is_on = w_mon.map(|x| x.on).unwrap_or(m.active);
                    if !is_on {
                        continue;
                    }
                    if m.key == d.key {
                        dragged_idx = active_keys.len();
                    }
                    if st.want_primary.as_ref() == Some(&m.key) || (st.want_primary.is_none() && m.primary) {
                        primary_idx = active_keys.len();
                    }
                    let (rw, rh) = w_mon.and_then(|x| x.res).unwrap_or((m.width, m.height));
                    let rot = w_mon.and_then(|x| x.rotation).unwrap_or(m.rotation);
                    let portrait = (rot % 360) == 90 || (rot % 360) == 270;
                    let (bw, bh) = if portrait {
                        (rw.min(rh) as i32, rw.max(rh) as i32)
                    } else {
                        (rw.max(rh) as i32, rw.min(rh) as i32)
                    };
                    let (px, py) = w_mon.and_then(|x| x.pos).unwrap_or((m.pos_x, m.pos_y));
                    active_keys.push(m.key.clone());
                    rects.push((px, py, bw.max(640), bh.max(480)));
                }

                snap_monitor_rects(&mut rects, dragged_idx, primary_idx);
                for (k, r) in active_keys.into_iter().zip(rects.into_iter()) {
                    if let Some(w) = st.want.get_mut(&k) {
                        w.pos = Some((r.0, r.1));
                    }
                }
                true
            });

            if was_dragging {
                let _ = ReleaseCapture();
                render_panel();
                return LRESULT(0);
            }

            let mut action_to_fire: Option<PanelAction> = None;
            let mut need_rerender = false;

            ACTIVE_PANEL.with(|cell| {
                let mut borrow = cell.borrow_mut();
                let Some(st) = borrow.as_mut() else {
                    return;
                };
                let target = st
                    .hits
                    .iter()
                    .find(|z| hit_rect(z.rect, x, y))
                    .map(|z| z.target.clone());
                if let Some(t) = target {
                    match t {
                        HitTarget::CanvasMonitor(_) => {}
                        HitTarget::ToggleSwitch(key) => {
                            if let Some(w) = st.want.get_mut(&key) {
                                w.on = !w.on;
                                need_rerender = true;
                            }
                        }
                        HitTarget::MakePrimary(key) => {
                            st.want_primary = Some(key);
                            need_rerender = true;
                        }
                        HitTarget::RotateBtn(key) => {
                            if let Some(w) = st.want.get_mut(&key) {
                                let cur = w.rotation.unwrap_or(0);
                                w.rotation = Some(next_rotation(cur));
                                need_rerender = true;
                            }
                        }
                        HitTarget::ResChip(key, rw, rh) => {
                            if let Some(w) = st.want.get_mut(&key) {
                                w.res = Some((rw, rh));
                                need_rerender = true;
                            }
                        }
                        HitTarget::HzChip(key, hz) => {
                            if let Some(w) = st.want.get_mut(&key) {
                                w.hz = Some(hz);
                                need_rerender = true;
                            }
                        }
                        HitTarget::ApplyBtn => {
                            action_to_fire = Some(PanelAction::Apply {
                                want: st.want.clone(),
                                primary: st.want_primary.clone(),
                            });
                        }
                        HitTarget::ShareBtn => {
                            action_to_fire = Some(PanelAction::ToggleShare);
                        }
                        HitTarget::SavePresetBtn => {
                            action_to_fire = Some(PanelAction::SavePreset);
                        }
                        HitTarget::SleepBtn => {
                            action_to_fire = Some(PanelAction::SleepDisplays);
                        }
                    }
                }
            });

            if let Some(act) = action_to_fire {
                let st_opt = ACTIVE_PANEL.with(|cell| cell.borrow_mut().take());
                if let Some(mut st) = st_opt {
                    let _ = DestroyWindow(st.hwnd);
                    (st.on_action)(act);
                }
            } else if need_rerender {
                render_panel();
            }
            LRESULT(0)
        }
        WM_KEYDOWN => {
            if wparam.0 as u32 == 0x1B {
                close_panel();
            }
            LRESULT(0)
        }
        WM_ACTIVATE => {
            if (wparam.0 & 0xFFFF) == 0 {
                close_panel();
            }
            LRESULT(0)
        }
        WM_NCDESTROY => LRESULT(0),
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}
