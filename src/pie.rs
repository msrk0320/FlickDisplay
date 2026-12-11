use crate::display::DisplayKey;
use std::cell::RefCell;
use std::f32::consts::PI;
use std::time::Instant;
use windows::core::w;
use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, POINT, RECT, SIZE, WPARAM};
use windows::Win32::Graphics::Direct2D::Common::{
    D2D1_ALPHA_MODE_PREMULTIPLIED, D2D1_COLOR_F, D2D1_FILL_MODE_ALTERNATE, D2D1_PIXEL_FORMAT,
    D2D_RECT_F, D2D_SIZE_U,
};
use windows_numerics::Vector2 as D2D_POINT_2F;
use windows::Win32::Graphics::Direct2D::{
    D2D1CreateFactory, ID2D1DCRenderTarget, ID2D1Factory, D2D1_BITMAP_INTERPOLATION_MODE_LINEAR,
    D2D1_BITMAP_PROPERTIES, D2D1_ELLIPSE, D2D1_FACTORY_TYPE_SINGLE_THREADED,
    D2D1_RENDER_TARGET_PROPERTIES, D2D1_RENDER_TARGET_TYPE_DEFAULT,
};
use windows::Win32::Graphics::DirectWrite::{
    DWriteCreateFactory, IDWriteFactory, IDWriteTextFormat, DWRITE_FACTORY_TYPE_SHARED,
    DWRITE_FONT_STRETCH_NORMAL, DWRITE_FONT_STYLE_NORMAL, DWRITE_FONT_WEIGHT_SEMI_BOLD,
    DWRITE_PARAGRAPH_ALIGNMENT_CENTER, DWRITE_TEXT_ALIGNMENT_CENTER,
};
use windows::Win32::Graphics::Dwm::DwmFlush;
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;
use windows::Win32::Graphics::Gdi::{
    BitBlt, CreateCompatibleDC, CreateDIBSection, DeleteDC, DeleteObject, GetDC, GetMonitorInfoW,
    MonitorFromPoint, ReleaseDC, SelectObject, AC_SRC_ALPHA, AC_SRC_OVER, BITMAPINFO,
    BITMAPINFOHEADER, BI_RGB, BLENDFUNCTION, DIB_RGB_COLORS, MONITORINFO, MONITOR_DEFAULTTONEAREST,
    SRCCOPY,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::HiDpi::GetDpiForMonitor;
use windows::Win32::UI::HiDpi::MDT_EFFECTIVE_DPI;
use windows::Win32::UI::Input::KeyboardAndMouse::GetAsyncKeyState;
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, GetCursorPos, KillTimer, LoadCursorW,
    RegisterClassW, SetForegroundWindow, SetTimer, ShowWindow, UpdateLayeredWindow, CS_HREDRAW,
    CS_VREDRAW, IDC_ARROW, SW_SHOW, ULW_ALPHA, WM_ACTIVATE, WM_KEYDOWN, WM_LBUTTONUP,
    WM_MOUSEMOVE, WM_NCDESTROY, WM_TIMER, WNDCLASSW, WS_EX_LAYERED, WS_EX_TOOLWINDOW,
    WS_EX_TOPMOST, WS_POPUP,
};

#[derive(Debug, Clone)]
pub enum PieAction {
    ToggleShare,
    ApplyPreset(usize),
    ShowMainMenu,
    SetPrimary(DisplayKey),
    BackToMain,
    OpenPanel,
}

#[derive(Debug, Clone)]
pub struct PieItem {
    pub glyph: char,
    pub title: String,
    pub sub: String,
    pub action: PieAction,
}

const PIE_DIP: f32 = 290.0;
const PIE_OUTER: f32 = 112.0;
const PIE_INNER: f32 = 44.0;
const PIE_LABEL_R: f32 = 78.0;
const PIE_DROP_R: f32 = 31.0;
const PIE_TIMER_ID: usize = 77;

/// Pure geometry helper: returns hovered slice index (0 at top, clockwise) or -1 in dead zone.
pub fn get_slice(dx: f64, dy: f64, count: usize, dead_zone: f64) -> isize {
    if count == 0 {
        return -1;
    }
    let dist = (dx * dx + dy * dy).sqrt();
    if dist < dead_zone {
        return -1;
    }
    let angle = (dx.atan2(-dy) * 180.0 / std::f64::consts::PI + 360.0) % 360.0;
    let step = 360.0 / count as f64;
    (((angle + step / 2.0) / step).floor() as usize % count) as isize
}

/// Returns slice picked on hotkey release; quick tap (<220ms) picks nothing so menu stays open.
pub fn get_hold_choice(dx: f64, dy: f64, count: usize, visible_ms: u128, dead_zone: f64) -> isize {
    if visible_ms < 220 {
        return -1;
    }
    get_slice(dx, dy, count, dead_zone)
}

struct PieState {
    hwnd: HWND,
    items: Vec<PieItem>,
    hover: isize,
    size_px: i32,
    dpi_scale: f32,
    origin_px: POINT,
    hold_mode: bool,
    hold_vks: Vec<i32>,
    opened_at: Instant,
    blurred_bg: Vec<u8>, // BGRA premultiplied blurred backdrop
    is_bright_bg: bool,
    d2d: ID2D1Factory,
    dwrite: IDWriteFactory,
    on_pick: Box<dyn FnMut(PieAction)>,
}

thread_local! {
    static ACTIVE_PIE: RefCell<Option<PieState>> = const { RefCell::new(None) };
    static PIE_CLASS_REGISTERED: RefCell<bool> = const { RefCell::new(false) };
}

pub fn close_pie() {
    let hwnd = ACTIVE_PIE.with(|cell| cell.borrow().as_ref().map(|s| s.hwnd));
    if let Some(h) = hwnd {
        unsafe {
            let _ = KillTimer(Some(h), PIE_TIMER_ID);
            let _ = DestroyWindow(h);
        }
    }
    ACTIVE_PIE.with(|cell| {
        *cell.borrow_mut() = None;
    });
}

pub fn show_pie(
    items: Vec<PieItem>,
    hold_mode: bool,
    hold_vks: Vec<i32>,
    on_pick: Box<dyn FnMut(PieAction)>,
) -> Result<(), String> {
    close_pie();

    unsafe {
        let hinst = GetModuleHandleW(None).map_err(|e| e.to_string())?;
        PIE_CLASS_REGISTERED.with(|reg| {
            if !*reg.borrow() {
                let wc = WNDCLASSW {
                    style: CS_HREDRAW | CS_VREDRAW,
                    lpfnWndProc: Some(pie_wnd_proc),
                    hInstance: hinst.into(),
                    hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
                    lpszClassName: w!("FlickDisplayPieClass"),
                    ..Default::default()
                };
                RegisterClassW(&wc);
                *reg.borrow_mut() = true;
            }
        });

        let mut cursor = POINT::default();
        let _ = GetCursorPos(&mut cursor);

        let hmon = MonitorFromPoint(cursor, MONITOR_DEFAULTTONEAREST);
        let mut mi = MONITORINFO {
            cbSize: std::mem::size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        let _ = GetMonitorInfoW(hmon, &mut mi);
        let work = mi.rcWork;

        let mut dpi_x = 96u32;
        let mut dpi_y = 96u32;
        let _ = GetDpiForMonitor(hmon, MDT_EFFECTIVE_DPI, &mut dpi_x, &mut dpi_y);
        let dpi_scale = (dpi_x as f32 / 96.0).max(1.0);
        let size_px = (PIE_DIP * dpi_scale).round() as i32;

        let win_x = (cursor.x - size_px / 2).clamp(work.left, (work.right - size_px).max(work.left));
        let win_y = (cursor.y - size_px / 2).clamp(work.top, (work.bottom - size_px).max(work.top));

        // Let any previous menu disappear before capturing backdrop
        let _ = DwmFlush();
        let (blurred_bg, is_bright_bg) = capture_and_blur_backdrop(win_x, win_y, size_px, size_px);

        let d2d: ID2D1Factory =
            D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None).map_err(|e| e.to_string())?;
        let dwrite: IDWriteFactory =
            DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED).map_err(|e| e.to_string())?;

        let hwnd = CreateWindowExW(
            WS_EX_LAYERED | WS_EX_TOPMOST | WS_EX_TOOLWINDOW,
            w!("FlickDisplayPieClass"),
            w!("FlickDisplay Pie"),
            WS_POPUP,
            win_x,
            win_y,
            size_px,
            size_px,
            None,
            None,
            Some(hinst.into()),
            None,
        )
        .map_err(|e| e.to_string())?;

        let state = PieState {
            hwnd,
            items,
            hover: -1,
            size_px,
            dpi_scale,
            origin_px: POINT {
                x: win_x + size_px / 2,
                y: win_y + size_px / 2,
            },
            hold_mode,
            hold_vks,
            opened_at: Instant::now(),
            blurred_bg,
            is_bright_bg,
            d2d,
            dwrite,
            on_pick,
        };

        ACTIVE_PIE.with(|cell| {
            *cell.borrow_mut() = Some(state);
        });

        render_pie_layered(win_x, win_y)?;
        let _ = ShowWindow(hwnd, SW_SHOW);
        let _ = SetForegroundWindow(hwnd);

        if hold_mode {
            SetTimer(Some(hwnd), PIE_TIMER_ID, 25, None);
        }
    }
    Ok(())
}

fn capture_and_blur_backdrop(x: i32, y: i32, w: i32, h: i32) -> (Vec<u8>, bool) {
    let mut pixels = vec![0u8; (w * h * 4) as usize];
    unsafe {
        let screen_dc = GetDC(None);
        let mem_dc = CreateCompatibleDC(Some(screen_dc));
        let mut bmi = BITMAPINFO::default();
        bmi.bmiHeader.biSize = std::mem::size_of::<BITMAPINFOHEADER>() as u32;
        bmi.bmiHeader.biWidth = w;
        bmi.bmiHeader.biHeight = -h; // top-down
        bmi.bmiHeader.biPlanes = 1;
        bmi.bmiHeader.biBitCount = 32;
        bmi.bmiHeader.biCompression = BI_RGB.0;

        let mut bits_ptr: *mut std::ffi::c_void = std::ptr::null_mut();
        if let Ok(hbmp) = CreateDIBSection(Some(screen_dc), &bmi, DIB_RGB_COLORS, &mut bits_ptr, None, 0) {
            let old = SelectObject(mem_dc, hbmp.into());
            let _ = BitBlt(mem_dc, 0, 0, w, h, Some(screen_dc), x, y, SRCCOPY);
            if !bits_ptr.is_null() {
                let src = std::slice::from_raw_parts(bits_ptr as *const u8, (w * h * 4) as usize);
                pixels.copy_from_slice(src);
            }
            SelectObject(mem_dc, old);
            let _ = DeleteObject(hbmp.into());
        }
        let _ = DeleteDC(mem_dc);
        ReleaseDC(None, screen_dc);
    }

    // Force full alpha & compute average brightness
    let mut lum_sum = 0u64;
    let count = (w * h).max(1) as u64;
    for chunk in pixels.chunks_exact_mut(4) {
        chunk[3] = 255;
        let b = chunk[0] as u64;
        let g = chunk[1] as u64;
        let r = chunk[2] as u64;
        lum_sum += (r * 299 + g * 587 + b * 114) / 1000;
    }
    let avg_brightness = (lum_sum as f32) / (count as f32 * 255.0);
    let is_bright = avg_brightness > 0.28;

    // 3-pass fast separable box blur (smooth Gaussian look in ~2ms)
    let radius = ((w as f32 * 0.055) as i32).clamp(6, 22);
    box_blur_bgra(&mut pixels, w as usize, h as usize, radius as usize);
    box_blur_bgra(&mut pixels, w as usize, h as usize, radius as usize);
    box_blur_bgra(&mut pixels, w as usize, h as usize, (radius / 2).max(3) as usize);

    (pixels, is_bright)
}

fn box_blur_bgra(buf: &mut [u8], w: usize, h: usize, r: usize) {
    if w == 0 || h == 0 || r == 0 {
        return;
    }
    let mut tmp = vec![0u8; buf.len()];
    let div = (r * 2 + 1) as u32;

    // Horizontal pass
    for y in 0..h {
        let row = y * w;
        let (mut sb, mut sg, mut sr) = (0u32, 0u32, 0u32);
        for dx in 0..=r {
            let x = dx.min(w - 1);
            let i = (row + x) * 4;
            sb += buf[i] as u32;
            sg += buf[i + 1] as u32;
            sr += buf[i + 2] as u32;
        }
        // left padding with edge pixel
        let edge = row * 4;
        sb += buf[edge] as u32 * r as u32;
        sg += buf[edge + 1] as u32 * r as u32;
        sr += buf[edge + 2] as u32 * r as u32;

        for x in 0..w {
            let out = (row + x) * 4;
            tmp[out] = (sb / div) as u8;
            tmp[out + 1] = (sg / div) as u8;
            tmp[out + 2] = (sr / div) as u8;
            tmp[out + 3] = 255;

            let remove_x = x.saturating_sub(r);
            let add_x = (x + r + 1).min(w - 1);
            let ri = (row + remove_x) * 4;
            let ai = (row + add_x) * 4;
            sb = sb + buf[ai] as u32 - buf[ri] as u32;
            sg = sg + buf[ai + 1] as u32 - buf[ri + 1] as u32;
            sr = sr + buf[ai + 2] as u32 - buf[ri + 2] as u32;
        }
    }

    // Vertical pass
    for x in 0..w {
        let (mut sb, mut sg, mut sr) = (0u32, 0u32, 0u32);
        for dy in 0..=r {
            let y = dy.min(h - 1);
            let i = (y * w + x) * 4;
            sb += tmp[i] as u32;
            sg += tmp[i + 1] as u32;
            sr += tmp[i + 2] as u32;
        }
        let edge = x * 4;
        sb += tmp[edge] as u32 * r as u32;
        sg += tmp[edge + 1] as u32 * r as u32;
        sr += tmp[edge + 2] as u32 * r as u32;

        for y in 0..h {
            let out = (y * w + x) * 4;
            buf[out] = (sb / div) as u8;
            buf[out + 1] = (sg / div) as u8;
            buf[out + 2] = (sr / div) as u8;
            buf[out + 3] = 255;

            let remove_y = y.saturating_sub(r);
            let add_y = (y + r + 1).min(h - 1);
            let ri = (remove_y * w + x) * 4;
            let ai = (add_y * w + x) * 4;
            sb = sb + tmp[ai] as u32 - tmp[ri] as u32;
            sg = sg + tmp[ai + 1] as u32 - tmp[ri + 1] as u32;
            sr = sr + tmp[ai + 2] as u32 - tmp[ri + 2] as u32;
        }
    }
}

fn color(r: u8, g: u8, b: u8, a: f32) -> D2D1_COLOR_F {
    D2D1_COLOR_F {
        r: r as f32 / 255.0,
        g: g as f32 / 255.0,
        b: b as f32 / 255.0,
        a,
    }
}

fn render_pie_layered(win_x: i32, win_y: i32) -> Result<(), String> {
    ACTIVE_PIE.with(|cell| {
        let borrow = cell.borrow();
        let Some(st) = borrow.as_ref() else {
            return Ok(());
        };
        let w = st.size_px;
        let h = st.size_px;
        let s = st.dpi_scale;
        let cx = (PIE_DIP / 2.0) * s;
        let cy = (PIE_DIP / 2.0) * s;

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
            let hbmp = CreateDIBSection(Some(screen_dc), &bmi, DIB_RGB_COLORS, &mut bits_ptr, None, 0)
                .map_err(|e| e.to_string())?;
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
            let rt: ID2D1DCRenderTarget = st
                .d2d
                .CreateDCRenderTarget(&rt_props)
                .map_err(|e| e.to_string())?;
            let rc = RECT {
                left: 0,
                top: 0,
                right: w,
                bottom: h,
            };
            rt.BindDC(mem_dc, &rc).map_err(|e| e.to_string())?;

            // Create ring geometry (outer - inner ellipse)
            let outer_geo = st
                .d2d
                .CreateEllipseGeometry(&D2D1_ELLIPSE {
                    point: D2D_POINT_2F { X: cx, Y: cy },
                    radiusX: PIE_OUTER * s,
                    radiusY: PIE_OUTER * s,
                })
                .map_err(|e| e.to_string())?;
            let inner_geo = st
                .d2d
                .CreateEllipseGeometry(&D2D1_ELLIPSE {
                    point: D2D_POINT_2F { X: cx, Y: cy },
                    radiusX: PIE_INNER * s,
                    radiusY: PIE_INNER * s,
                })
                .map_err(|e| e.to_string())?;
            let geos = [Some(outer_geo.into()), Some(inner_geo.into())];
            let ring_geo = st
                .d2d
                .CreateGeometryGroup(D2D1_FILL_MODE_ALTERNATE, &geos)
                .map_err(|e| e.to_string())?;

            // Upload blurred backdrop bitmap
            let bmp_props = D2D1_BITMAP_PROPERTIES {
                pixelFormat: D2D1_PIXEL_FORMAT {
                    format: DXGI_FORMAT_B8G8R8A8_UNORM,
                    alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
                },
                dpiX: 96.0,
                dpiY: 96.0,
            };
            let bg_bmp = rt
                .CreateBitmap(
                    D2D_SIZE_U {
                        width: w as u32,
                        height: h as u32,
                    },
                    Some(st.blurred_bg.as_ptr() as *const _),
                    (w * 4) as u32,
                    &bmp_props,
                )
                .map_err(|e| e.to_string())?;

            let layer = rt.CreateLayer(None).map_err(|e| e.to_string())?;
            let icon_fmt: IDWriteTextFormat = st
                .dwrite
                .CreateTextFormat(
                    w!("Segoe Fluent Icons"),
                    None,
                    DWRITE_FONT_WEIGHT_SEMI_BOLD,
                    DWRITE_FONT_STYLE_NORMAL,
                    DWRITE_FONT_STRETCH_NORMAL,
                    17.0 * s,
                    w!("en-us"),
                )
                .map_err(|e| e.to_string())?;
            let _ = icon_fmt.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_CENTER);
            let _ = icon_fmt.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER);

            let label_fmt: IDWriteTextFormat = st
                .dwrite
                .CreateTextFormat(
                    w!("Segoe UI"),
                    None,
                    DWRITE_FONT_WEIGHT_SEMI_BOLD,
                    DWRITE_FONT_STYLE_NORMAL,
                    DWRITE_FONT_STRETCH_NORMAL,
                    10.5 * s,
                    w!("en-us"),
                )
                .map_err(|e| e.to_string())?;
            let _ = label_fmt.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_CENTER);
            let _ = label_fmt.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER);

            rt.BeginDraw();
            rt.Clear(Some(&color(0, 0, 0, 0.0)));

            // 1. Soft outer shadow ring
            for step in (1..=4).rev() {
                let extra = step as f32 * 3.0 * s;
                let shadow_brush = rt
                    .CreateSolidColorBrush(&color(0, 0, 0, 0.11), None)
                    .map_err(|e| e.to_string())?;
                rt.FillEllipse(
                    &D2D1_ELLIPSE {
                        point: D2D_POINT_2F {
                            X: cx,
                            Y: cy + 5.0 * s,
                        },
                        radiusX: PIE_OUTER * s + extra,
                        radiusY: PIE_OUTER * s + extra,
                    },
                    &shadow_brush,
                );
            }

            // 2. Clipped frosted-glass ring (blurred backdrop + adaptive tint)
            let layer_params = windows::Win32::Graphics::Direct2D::D2D1_LAYER_PARAMETERS {
                contentBounds: D2D_RECT_F {
                    left: 0.0,
                    top: 0.0,
                    right: w as f32,
                    bottom: h as f32,
                },
                geometricMask: std::mem::ManuallyDrop::new(Some(ring_geo.clone().into())),
                maskAntialiasMode: windows::Win32::Graphics::Direct2D::D2D1_ANTIALIAS_MODE_PER_PRIMITIVE,
                maskTransform: windows_numerics::Matrix3x2::identity(),
                opacity: 1.0,
                opacityBrush: std::mem::ManuallyDrop::new(None),
                layerOptions: windows::Win32::Graphics::Direct2D::D2D1_LAYER_OPTIONS_NONE,
            };
            rt.PushLayer(&layer_params, &layer);
            rt.DrawBitmap(
                &bg_bmp,
                Some(&D2D_RECT_F {
                    left: 0.0,
                    top: 0.0,
                    right: w as f32,
                    bottom: h as f32,
                }),
                1.0,
                D2D1_BITMAP_INTERPOLATION_MODE_LINEAR,
                None,
            );
            let tint = if st.is_bright_bg {
                color(40, 42, 48, 0.68)
            } else {
                color(150, 155, 165, 0.34)
            };
            let tint_brush = rt.CreateSolidColorBrush(&tint, None).map_err(|e| e.to_string())?;
            rt.FillRectangle(
                &D2D_RECT_F {
                    left: 0.0,
                    top: 0.0,
                    right: w as f32,
                    bottom: h as f32,
                },
                &tint_brush,
            );
            rt.PopLayer();
            let _ = std::mem::ManuallyDrop::into_inner(layer_params.geometricMask);

            // 3. Glass specular edge highlight
            let rim_brush = rt
                .CreateSolidColorBrush(&color(255, 255, 255, 0.38), None)
                .map_err(|e| e.to_string())?;
            rt.DrawGeometry(&ring_geo, &rim_brush, 1.0 * s, None);

            // 4. Solid dark center hub
            let hub_brush = rt
                .CreateSolidColorBrush(&color(34, 34, 38, 0.95), None)
                .map_err(|e| e.to_string())?;
            rt.FillEllipse(
                &D2D1_ELLIPSE {
                    point: D2D_POINT_2F { X: cx, Y: cy },
                    radiusX: 40.0 * s,
                    radiusY: 40.0 * s,
                },
                &hub_brush,
            );
            let hub_rim = rt
                .CreateSolidColorBrush(&color(255, 255, 255, 0.16), None)
                .map_err(|e| e.to_string())?;
            rt.DrawEllipse(
                &D2D1_ELLIPSE {
                    point: D2D_POINT_2F { X: cx, Y: cy },
                    radiusX: 40.0 * s,
                    radiusY: 40.0 * s,
                },
                &hub_rim,
                1.0 * s,
                None,
            );

            // 5. White selection droplet on hovered slice
            let count = st.items.len();
            if st.hover >= 0 && (st.hover as usize) < count {
                let a = 2.0 * PI * (st.hover as f32) / (count as f32);
                let dx = cx + PIE_LABEL_R * s * a.sin();
                let dy = cy - PIE_LABEL_R * s * a.cos();
                let drop_brush = rt
                    .CreateSolidColorBrush(&color(255, 255, 255, 0.93), None)
                    .map_err(|e| e.to_string())?;
                rt.FillEllipse(
                    &D2D1_ELLIPSE {
                        point: D2D_POINT_2F { X: dx, Y: dy },
                        radiusX: PIE_DROP_R * s,
                        radiusY: PIE_DROP_R * s,
                    },
                    &drop_brush,
                );
            }

            // 6. Slice icons & labels
            let white_brush = rt
                .CreateSolidColorBrush(&color(245, 245, 247, 1.0), None)
                .map_err(|e| e.to_string())?;
            let dark_brush = rt
                .CreateSolidColorBrush(&color(15, 15, 18, 1.0), None)
                .map_err(|e| e.to_string())?;

            for (i, item) in st.items.iter().enumerate() {
                let a = 2.0 * PI * (i as f32) / (count.max(1) as f32);
                let sx = cx + PIE_LABEL_R * s * a.sin();
                let sy = cy - PIE_LABEL_R * s * a.cos();
                let brush = if i as isize == st.hover {
                    &dark_brush
                } else {
                    &white_brush
                };

                let glyph_w: Vec<u16> = item.glyph.to_string().encode_utf16().collect();
                rt.DrawText(
                    &glyph_w,
                    &icon_fmt,
                    &D2D_RECT_F {
                        left: sx - 28.0 * s,
                        top: sy - 20.0 * s,
                        right: sx + 28.0 * s,
                        bottom: sy + 2.0 * s,
                    },
                    brush,
                    windows::Win32::Graphics::Direct2D::D2D1_DRAW_TEXT_OPTIONS_NONE,
                    windows::Win32::Graphics::DirectWrite::DWRITE_MEASURING_MODE_NATURAL,
                );

                let title_w: Vec<u16> = item.title.encode_utf16().collect();
                rt.DrawText(
                    &title_w,
                    &label_fmt,
                    &D2D_RECT_F {
                        left: sx - 32.0 * s,
                        top: sy + 2.0 * s,
                        right: sx + 32.0 * s,
                        bottom: sy + 20.0 * s,
                    },
                    brush,
                    windows::Win32::Graphics::Direct2D::D2D1_DRAW_TEXT_OPTIONS_NONE,
                    windows::Win32::Graphics::DirectWrite::DWRITE_MEASURING_MODE_NATURAL,
                );
            }

            // 7. Center caption text
            let caption = if st.hover >= 0 && (st.hover as usize) < count {
                st.items[st.hover as usize].sub.as_str()
            } else {
                "FlickDisplay"
            };
            let cap_w: Vec<u16> = caption.encode_utf16().collect();
            let cap_brush = rt
                .CreateSolidColorBrush(&color(235, 235, 240, 0.92), None)
                .map_err(|e| e.to_string())?;
            rt.DrawText(
                &cap_w,
                &label_fmt,
                &D2D_RECT_F {
                    left: cx - 35.0 * s,
                    top: cy - 22.0 * s,
                    right: cx + 35.0 * s,
                    bottom: cy + 22.0 * s,
                },
                &cap_brush,
                windows::Win32::Graphics::Direct2D::D2D1_DRAW_TEXT_OPTIONS_NONE,
                windows::Win32::Graphics::DirectWrite::DWRITE_MEASURING_MODE_NATURAL,
            );

            rt.EndDraw(None, None).map_err(|e| e.to_string())?;

            let dst_pt = POINT { x: win_x, y: win_y };
            let src_pt = POINT { x: 0, y: 0 };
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
                Some(&dst_pt),
                Some(&sz),
                Some(mem_dc),
                Some(&src_pt),
                COLORREF(0),
                Some(&blend),
                ULW_ALPHA,
            );

            SelectObject(mem_dc, old);
            let _ = DeleteObject(hbmp.into());
            let _ = DeleteDC(mem_dc);
            ReleaseDC(None, screen_dc);
        }
        Ok(())
    })
}

fn rerender_current_pie() {
    let pos = ACTIVE_PIE.with(|cell| {
        cell.borrow().as_ref().map(|st| {
            (
                st.origin_px.x - st.size_px / 2,
                st.origin_px.y - st.size_px / 2,
            )
        })
    });
    if let Some((x, y)) = pos {
        let _ = render_pie_layered(x, y);
    }
}

fn trigger_slice(idx: isize) {
    let picked = ACTIVE_PIE.with(|cell| {
        let mut borrow = cell.borrow_mut();
        let st = borrow.as_mut()?;
        if idx < 0 || (idx as usize) >= st.items.len() {
            return None;
        }
        let action = st.items[idx as usize].action.clone();
        Some(action)
    });

    if let Some(action) = picked {
        // Extract callback before closing so DestroyWindow doesn't drop it early
        let cb = ACTIVE_PIE.with(|cell| cell.borrow_mut().take());
        if let Some(mut st) = cb {
            unsafe {
                let _ = KillTimer(Some(st.hwnd), PIE_TIMER_ID);
                let _ = DestroyWindow(st.hwnd);
            }
            (st.on_pick)(action);
        }
    }
}

unsafe extern "system" fn pie_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_TIMER if wparam.0 == PIE_TIMER_ID => {
            let mut cursor = POINT::default();
            let _ = GetCursorPos(&mut cursor);

            let (still_held, new_hover, release_pick) = ACTIVE_PIE.with(|cell| {
                let mut borrow = cell.borrow_mut();
                let Some(st) = borrow.as_mut() else {
                    return (false, None, None);
                };
                let held = st
                    .hold_vks
                    .iter()
                    .all(|&vk| (GetAsyncKeyState(vk) as u16 & 0x8000) != 0);
                let dx = (cursor.x - st.origin_px.x) as f64;
                let dy = (cursor.y - st.origin_px.y) as f64;
                let dead = (PIE_INNER * st.dpi_scale) as f64;

                if held {
                    let i = get_slice(dx, dy, st.items.len(), dead);
                    if i != st.hover {
                        st.hover = i;
                        return (true, Some(i), None);
                    }
                    (true, None, None)
                } else {
                    st.hold_mode = false;
                    let pick = get_hold_choice(
                        dx,
                        dy,
                        st.items.len(),
                        st.opened_at.elapsed().as_millis(),
                        dead,
                    );
                    if pick < 0 {
                        st.hover = -1;
                        return (false, Some(-1), None);
                    }
                    (false, None, Some(pick))
                }
            });

            if !still_held {
                let _ = KillTimer(Some(hwnd), PIE_TIMER_ID);
            }
            if let Some(pick) = release_pick {
                trigger_slice(pick);
            } else if new_hover.is_some() {
                rerender_current_pie();
            }
            LRESULT(0)
        }
        WM_MOUSEMOVE => {
            let x = (lparam.0 & 0xFFFF) as i16 as f64;
            let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as f64;
            let changed = ACTIVE_PIE.with(|cell| {
                let mut borrow = cell.borrow_mut();
                let Some(st) = borrow.as_mut() else {
                    return false;
                };
                if st.hold_mode {
                    return false;
                }
                let half = st.size_px as f64 / 2.0;
                let dx = x - half;
                let dy = y - half;
                let dist = (dx * dx + dy * dy).sqrt();
                let outer = (PIE_OUTER * st.dpi_scale) as f64;
                let inner = (PIE_INNER * st.dpi_scale) as f64;
                let i = if dist > outer {
                    -1
                } else {
                    get_slice(dx, dy, st.items.len(), inner)
                };
                if i != st.hover {
                    st.hover = i;
                    return true;
                }
                false
            });
            if changed {
                rerender_current_pie();
            }
            LRESULT(0)
        }
        WM_LBUTTONUP => {
            let x = (lparam.0 & 0xFFFF) as i16 as f64;
            let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as f64;
            let idx = ACTIVE_PIE.with(|cell| {
                let borrow = cell.borrow();
                let Some(st) = borrow.as_ref() else {
                    return -1;
                };
                let half = st.size_px as f64 / 2.0;
                let dx = x - half;
                let dy = y - half;
                let dist = (dx * dx + dy * dy).sqrt();
                let outer = (PIE_OUTER * st.dpi_scale) as f64;
                let inner = (PIE_INNER * st.dpi_scale) as f64;
                if dist > outer {
                    -1
                } else {
                    get_slice(dx, dy, st.items.len(), inner)
                }
            });
            if idx >= 0 {
                trigger_slice(idx);
            } else {
                close_pie();
            }
            LRESULT(0)
        }
        WM_KEYDOWN => {
            let vk = wparam.0 as u32;
            if vk == 0x1B {
                // Escape
                close_pie();
            } else if (0x31..=0x39).contains(&vk) {
                trigger_slice((vk - 0x31) as isize);
            } else if (0x61..=0x69).contains(&vk) {
                trigger_slice((vk - 0x61) as isize);
            }
            LRESULT(0)
        }
        WM_ACTIVATE => {
            if (wparam.0 & 0xFFFF) == 0 {
                close_pie();
            }
            LRESULT(0)
        }
        WM_NCDESTROY => LRESULT(0),
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pie_slice_angles_and_deadzone() {
        assert_eq!(get_slice(0.0, -100.0, 6, 44.0), 0); // top
        assert_eq!(get_slice(87.0, -50.0, 6, 44.0), 1); // top-right
        assert_eq!(get_slice(0.0, 100.0, 6, 44.0), 3); // bottom
        assert_eq!(get_slice(-87.0, -50.0, 6, 44.0), 5); // top-left
        assert_eq!(get_slice(10.0, 10.0, 6, 44.0), -1); // dead zone
    }

    #[test]
    fn quick_tap_does_not_fire_hold_choice() {
        assert_eq!(get_hold_choice(0.0, -100.0, 6, 120, 44.0), -1);
        assert_eq!(get_hold_choice(0.0, -100.0, 6, 400, 44.0), 0);
    }
}
