use crate::config::{get_autostart_mode, AutostartMode};
use std::cell::RefCell;
use std::f32::consts::PI;
use windows::core::w;
use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, POINT, RECT, SIZE, WPARAM};
use windows::Win32::Graphics::Direct2D::Common::{
    D2D1_ALPHA_MODE_PREMULTIPLIED, D2D1_COLOR_F, D2D1_FILL_MODE_ALTERNATE, D2D1_PIXEL_FORMAT,
    D2D_RECT_F,
};
use windows::Win32::Graphics::Direct2D::{
    D2D1CreateFactory, ID2D1DCRenderTarget, ID2D1Factory, D2D1_ELLIPSE,
    D2D1_FACTORY_TYPE_SINGLE_THREADED, D2D1_RENDER_TARGET_PROPERTIES,
    D2D1_RENDER_TARGET_TYPE_DEFAULT, D2D1_ROUNDED_RECT,
};
use windows::Win32::Graphics::DirectWrite::{
    DWriteCreateFactory, IDWriteFactory, IDWriteTextFormat, DWRITE_FACTORY_TYPE_SHARED,
    DWRITE_FONT_STRETCH_NORMAL, DWRITE_FONT_STYLE_NORMAL, DWRITE_FONT_WEIGHT_NORMAL,
    DWRITE_FONT_WEIGHT_SEMI_BOLD, DWRITE_PARAGRAPH_ALIGNMENT_CENTER,
    DWRITE_TEXT_ALIGNMENT_CENTER, DWRITE_TEXT_ALIGNMENT_LEADING, DWRITE_WORD_WRAPPING_WRAP,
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
    CreateWindowExW, DefWindowProcW, DestroyWindow, GetCursorPos, LoadCursorW, RegisterClassW,
    SetForegroundWindow, ShowWindow, UpdateLayeredWindow, CS_HREDRAW, CS_VREDRAW, IDC_ARROW,
    SW_SHOW, ULW_ALPHA, WM_KEYDOWN, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEMOVE, WM_NCDESTROY,
    WNDCLASSW, WS_EX_LAYERED, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP,
};
use windows_numerics::Vector2 as D2D_POINT_2F;

const TUT_W: f32 = 488.0;
const TUT_H: f32 = 412.0;
const STEP_COUNT: usize = 4;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TutorialAction {
    SetAutostart(AutostartMode),
    OpenPanel,
    Closed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum HitTarget {
    CloseBtn,
    SkipOrPanelBtn,
    BackBtn,
    NextOrDoneBtn,
    StepDot(usize),
    AutostartPill(AutostartMode),
}

#[derive(Debug, Clone, Copy)]
struct HitZone {
    rect: D2D_RECT_F,
    target: HitTarget,
}

struct DragWin {
    start_cursor: POINT,
    orig_x: i32,
    orig_y: i32,
}

struct TutorialState {
    hwnd: HWND,
    w_px: i32,
    h_px: i32,
    x_px: i32,
    y_px: i32,
    s: f32,
    step: usize,
    hotkey_label: String,
    autostart_mode: AutostartMode,
    default_delay_secs: u32,
    hits: Vec<HitZone>,
    hover_idx: Option<usize>,
    drag: Option<DragWin>,
    d2d: ID2D1Factory,
    header_fmt: IDWriteTextFormat,
    title_fmt: IDWriteTextFormat,
    body_fmt: IDWriteTextFormat,
    center_sub_fmt: IDWriteTextFormat,
    chip_fmt: IDWriteTextFormat,
    btn_fmt: IDWriteTextFormat,
    glyph_fmt: IDWriteTextFormat,
    on_action: Option<Box<dyn FnMut(TutorialAction)>>,
}

thread_local! {
    static ACTIVE_TUTORIAL: RefCell<Option<TutorialState>> = const { RefCell::new(None) };
    static TUTORIAL_REG: RefCell<bool> = const { RefCell::new(false) };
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

fn draw_text(
    rt: &ID2D1DCRenderTarget,
    text: &str,
    fmt: &IDWriteTextFormat,
    rect: D2D_RECT_F,
    brush: &windows::Win32::Graphics::Direct2D::ID2D1SolidColorBrush,
) {
    let w: Vec<u16> = text.encode_utf16().collect();
    unsafe {
        rt.DrawText(
            &w,
            fmt,
            &rect,
            brush,
            windows::Win32::Graphics::Direct2D::D2D1_DRAW_TEXT_OPTIONS_NONE,
            windows::Win32::Graphics::DirectWrite::DWRITE_MEASURING_MODE_NATURAL,
        );
    }
}

pub fn close_tutorial() {
    let st_opt = ACTIVE_TUTORIAL.with(|cell| cell.borrow_mut().take());
    if let Some(st) = st_opt {
        unsafe {
            let _ = DestroyWindow(st.hwnd);
        }
    }
}

fn finish_tutorial(action: TutorialAction) {
    let st_opt = ACTIVE_TUTORIAL.with(|cell| cell.borrow_mut().take());
    if let Some(mut st) = st_opt {
        unsafe {
            let _ = DestroyWindow(st.hwnd);
        }
        if let Some(mut cb) = st.on_action.take() {
            cb(action);
        }
    }
}

pub fn show_tutorial(
    hotkey_label: String,
    autostart_mode: AutostartMode,
    default_delay_secs: u32,
    on_action: Box<dyn FnMut(TutorialAction)>,
) -> Result<(), String> {
    close_tutorial();

    unsafe {
        let hinst = GetModuleHandleW(None).map_err(|e| e.to_string())?;
        TUTORIAL_REG.with(|reg| {
            if !*reg.borrow() {
                let wc = WNDCLASSW {
                    style: CS_HREDRAW | CS_VREDRAW,
                    lpfnWndProc: Some(tutorial_wnd_proc),
                    hInstance: hinst.into(),
                    hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
                    lpszClassName: w!("FlickDisplayTutorialClass"),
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

        let w_px = (TUT_W * s).round() as i32;
        let h_px = (TUT_H * s).round() as i32;
        let x_px = work.left + (work.right - work.left - w_px) / 2;
        let y_px = work.top + (work.bottom - work.top - h_px) / 2;

        let d2d: ID2D1Factory =
            D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None).map_err(|e| e.to_string())?;
        let dwrite: IDWriteFactory =
            DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED).map_err(|e| e.to_string())?;

        let header_fmt = dwrite
            .CreateTextFormat(
                w!("Segoe UI"),
                None,
                DWRITE_FONT_WEIGHT_SEMI_BOLD,
                DWRITE_FONT_STYLE_NORMAL,
                DWRITE_FONT_STRETCH_NORMAL,
                14.0 * s,
                w!("en-us"),
            )
            .map_err(|e| e.to_string())?;
        let _ = header_fmt.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER);

        let title_fmt = dwrite
            .CreateTextFormat(
                w!("Segoe UI"),
                None,
                DWRITE_FONT_WEIGHT_SEMI_BOLD,
                DWRITE_FONT_STYLE_NORMAL,
                DWRITE_FONT_STRETCH_NORMAL,
                18.0 * s,
                w!("en-us"),
            )
            .map_err(|e| e.to_string())?;
        let _ = title_fmt.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_LEADING);

        let body_fmt = dwrite
            .CreateTextFormat(
                w!("Segoe UI"),
                None,
                DWRITE_FONT_WEIGHT_NORMAL,
                DWRITE_FONT_STYLE_NORMAL,
                DWRITE_FONT_STRETCH_NORMAL,
                13.0 * s,
                w!("en-us"),
            )
            .map_err(|e| e.to_string())?;
        let _ = body_fmt.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_LEADING);
        let _ = body_fmt.SetWordWrapping(DWRITE_WORD_WRAPPING_WRAP);

        let center_sub_fmt = dwrite
            .CreateTextFormat(
                w!("Segoe UI"),
                None,
                DWRITE_FONT_WEIGHT_NORMAL,
                DWRITE_FONT_STYLE_NORMAL,
                DWRITE_FONT_STRETCH_NORMAL,
                11.5 * s,
                w!("en-us"),
            )
            .map_err(|e| e.to_string())?;
        let _ = center_sub_fmt.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_CENTER);
        let _ = center_sub_fmt.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER);

        let chip_fmt = dwrite
            .CreateTextFormat(
                w!("Segoe UI"),
                None,
                DWRITE_FONT_WEIGHT_SEMI_BOLD,
                DWRITE_FONT_STYLE_NORMAL,
                DWRITE_FONT_STRETCH_NORMAL,
                11.5 * s,
                w!("en-us"),
            )
            .map_err(|e| e.to_string())?;
        let _ = chip_fmt.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_CENTER);
        let _ = chip_fmt.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER);

        let btn_fmt = dwrite
            .CreateTextFormat(
                w!("Segoe UI"),
                None,
                DWRITE_FONT_WEIGHT_SEMI_BOLD,
                DWRITE_FONT_STYLE_NORMAL,
                DWRITE_FONT_STRETCH_NORMAL,
                13.0 * s,
                w!("en-us"),
            )
            .map_err(|e| e.to_string())?;
        let _ = btn_fmt.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_CENTER);
        let _ = btn_fmt.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER);

        let glyph_fmt = dwrite
            .CreateTextFormat(
                w!("Segoe Fluent Icons"),
                None,
                DWRITE_FONT_WEIGHT_NORMAL,
                DWRITE_FONT_STYLE_NORMAL,
                DWRITE_FONT_STRETCH_NORMAL,
                14.0 * s,
                w!("en-us"),
            )
            .map_err(|e| e.to_string())?;
        let _ = glyph_fmt.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_CENTER);
        let _ = glyph_fmt.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER);

        let hwnd = CreateWindowExW(
            WS_EX_LAYERED | WS_EX_TOPMOST | WS_EX_TOOLWINDOW,
            w!("FlickDisplayTutorialClass"),
            w!("Welcome to FlickDisplay"),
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

        ACTIVE_TUTORIAL.with(|cell| {
            *cell.borrow_mut() = Some(TutorialState {
                hwnd,
                w_px,
                h_px,
                x_px,
                y_px,
                s,
                step: 0,
                hotkey_label,
                autostart_mode,
                default_delay_secs: default_delay_secs.max(5),
                hits: Vec::new(),
                hover_idx: None,
                drag: None,
                d2d,
                header_fmt,
                title_fmt,
                body_fmt,
                center_sub_fmt,
                chip_fmt,
                btn_fmt,
                glyph_fmt,
                on_action: Some(on_action),
            });
        });

        render_tutorial();
        let _ = ShowWindow(hwnd, SW_SHOW);
        let _ = SetForegroundWindow(hwnd);
    }
    Ok(())
}

fn step_copy(step: usize, hotkey: &str) -> (&'static str, String) {
    match step {
        0 => (
            "Instant Radial Pie Menu",
            format!(
                "Hold {hotkey}, flick toward a preset slice, and release to switch layouts in a split second.\nOr tap {hotkey} quickly, then click any slice or press 1–9 (Esc cancels)."
            ),
        ),
        1 => (
            "Full Control in the Tray Flyout",
            "Left-click the FlickDisplay tray icon to toggle any combination of monitors, drag screens to snap them flush, change resolution, Hz, or rotation, and save your layout as a pie preset."
                .into(),
        ),
        2 => (
            "1-Click Share Mode & 15s Safety",
            "Switch to a clean 1080p screen-share layout in one click — FlickDisplay saves your exact monitors, positions, and DPI to disk (even across reboots). Every change auto-reverts in 15s unless you click Keep."
                .into(),
        ),
        _ => (
            "Choose How FlickDisplay Starts",
            "Pick an optional Windows startup mode above (Delayed startup waits after login so display drivers & taskbar settle first). You can change this or reopen this guide anytime by right-clicking the tray icon."
                .into(),
        ),
    }
}

fn delayed_pill_secs(default_delay_secs: u32, current: AutostartMode) -> (u32, u32) {
    // Two delayed preset pills: 15s and 30s (or custom configured delay if != 15)
    let second = match current {
        AutostartMode::Delayed(n) if n != 15 => n,
        _ if default_delay_secs != 15 && default_delay_secs > 0 => default_delay_secs,
        _ => 30,
    };
    (15, second)
}

fn render_tutorial() {
    ACTIVE_TUTORIAL.with(|cell| {
        let mut borrow = cell.borrow_mut();
        let Some(st) = borrow.as_mut() else {
            return;
        };

        let w = st.w_px;
        let h = st.h_px;
        let s = st.s;
        let step = st.step;
        let hover_target = st.hover_idx.and_then(|i| st.hits.get(i).map(|z| z.target));
        let mut new_hits: Vec<HitZone> = Vec::new();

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
            let Ok(hbmp) = CreateDIBSection(
                Some(screen_dc),
                &bmi,
                DIB_RGB_COLORS,
                &mut bits_ptr,
                None,
                0,
            ) else {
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
            let Ok(rt): Result<ID2D1DCRenderTarget, _> = st.d2d.CreateDCRenderTarget(&rt_props)
            else {
                SelectObject(mem_dc, old);
                let _ = DeleteObject(hbmp.into());
                let _ = DeleteDC(mem_dc);
                ReleaseDC(None, screen_dc);
                return;
            };
            let rc = RECT {
                left: 0,
                top: 0,
                right: w,
                bottom: h,
            };
            if rt.BindDC(mem_dc, &rc).is_err() {
                SelectObject(mem_dc, old);
                let _ = DeleteObject(hbmp.into());
                let _ = DeleteDC(mem_dc);
                ReleaseDC(None, screen_dc);
                return;
            }

            rt.BeginDraw();
            rt.Clear(Some(&c(0, 0, 0, 0.0)));

            // Palette matching FlickDisplay's frosted-dark design system
            let bg = rt.CreateSolidColorBrush(&c(26, 28, 34, 0.97), None).unwrap();
            let stage_bg = rt.CreateSolidColorBrush(&c(17, 19, 24, 1.0), None).unwrap();
            let border = rt.CreateSolidColorBrush(&c(255, 255, 255, 0.15), None).unwrap();
            let subtle_border = rt.CreateSolidColorBrush(&c(255, 255, 255, 0.08), None).unwrap();
            let white = rt.CreateSolidColorBrush(&c(244, 246, 250, 1.0), None).unwrap();
            let body_col = rt.CreateSolidColorBrush(&c(188, 194, 206, 1.0), None).unwrap();
            let muted = rt.CreateSolidColorBrush(&c(138, 145, 160, 1.0), None).unwrap();
            let dark = rt.CreateSolidColorBrush(&c(14, 16, 20, 1.0), None).unwrap();
            let accent = rt.CreateSolidColorBrush(&c(76, 194, 255, 1.0), None).unwrap();
            let accent_hover = rt.CreateSolidColorBrush(&c(108, 208, 255, 1.0), None).unwrap();
            let accent_soft = rt.CreateSolidColorBrush(&c(76, 194, 255, 0.16), None).unwrap();
            let amber = rt.CreateSolidColorBrush(&c(245, 166, 35, 1.0), None).unwrap();
            let amber_soft = rt.CreateSolidColorBrush(&c(245, 166, 35, 0.16), None).unwrap();
            let green = rt.CreateSolidColorBrush(&c(78, 214, 146, 1.0), None).unwrap();
            let green_soft = rt.CreateSolidColorBrush(&c(78, 214, 146, 0.14), None).unwrap();
            let chip_bg = rt.CreateSolidColorBrush(&c(44, 48, 58, 1.0), None).unwrap();
            let chip_hover = rt.CreateSolidColorBrush(&c(60, 65, 78, 1.0), None).unwrap();
            let key_bg = rt.CreateSolidColorBrush(&c(38, 41, 50, 1.0), None).unwrap();
            let key_shadow = rt.CreateSolidColorBrush(&c(8, 9, 12, 0.75), None).unwrap();

            // Outer rounded card
            let card_rr = D2D1_ROUNDED_RECT {
                rect: D2D_RECT_F {
                    left: 1.0 * s,
                    top: 1.0 * s,
                    right: (TUT_W - 1.0) * s,
                    bottom: (TUT_H - 1.0) * s,
                },
                radiusX: 14.0 * s,
                radiusY: 14.0 * s,
            };
            rt.FillRoundedRectangle(&card_rr, &bg);
            rt.DrawRoundedRectangle(&card_rr, &border, 1.0 * s, None);

            // Header bar (draggable)
            rt.FillEllipse(
                &D2D1_ELLIPSE {
                    point: D2D_POINT_2F {
                        X: 28.0 * s,
                        Y: 28.0 * s,
                    },
                    radiusX: 5.0 * s,
                    radiusY: 5.0 * s,
                },
                &accent,
            );
            draw_text(
                &rt,
                "FlickDisplay",
                &st.header_fmt,
                D2D_RECT_F {
                    left: 40.0 * s,
                    top: 14.0 * s,
                    right: 150.0 * s,
                    bottom: 42.0 * s,
                },
                &white,
            );

            // Step badge pill in header
            let step_badge = format!("Quick Guide · {}/{}", step + 1, STEP_COUNT);
            let badge_r = D2D_RECT_F {
                left: 136.0 * s,
                top: 17.0 * s,
                right: 256.0 * s,
                bottom: 39.0 * s,
            };
            rt.FillRoundedRectangle(
                &D2D1_ROUNDED_RECT {
                    rect: badge_r,
                    radiusX: 6.0 * s,
                    radiusY: 6.0 * s,
                },
                &chip_bg,
            );
            draw_text(&rt, &step_badge, &st.center_sub_fmt, badge_r, &muted);

            // Close button (top-right)
            let close_r = D2D_RECT_F {
                left: (TUT_W - 44.0) * s,
                top: 14.0 * s,
                right: (TUT_W - 14.0) * s,
                bottom: 40.0 * s,
            };
            if hover_target == Some(HitTarget::CloseBtn) {
                rt.FillRoundedRectangle(
                    &D2D1_ROUNDED_RECT {
                        rect: close_r,
                        radiusX: 7.0 * s,
                        radiusY: 7.0 * s,
                    },
                    &chip_hover,
                );
            }
            draw_text(
                &rt,
                "✕",
                &st.btn_fmt,
                close_r,
                if hover_target == Some(HitTarget::CloseBtn) {
                    &white
                } else {
                    &muted
                },
            );
            new_hits.push(HitZone {
                rect: close_r,
                target: HitTarget::CloseBtn,
            });

            // Illustration Stage
            let stage_r = D2D_RECT_F {
                left: 20.0 * s,
                top: 52.0 * s,
                right: (TUT_W - 20.0) * s,
                bottom: 214.0 * s,
            };
            let stage_rr = D2D1_ROUNDED_RECT {
                rect: stage_r,
                radiusX: 12.0 * s,
                radiusY: 12.0 * s,
            };
            rt.FillRoundedRectangle(&stage_rr, &stage_bg);
            rt.DrawRoundedRectangle(&stage_rr, &subtle_border, 1.0 * s, None);

            // ---- Step-specific bespoke Direct2D illustrations ----
            match step {
                0 => {
                    // Miniature frosted radial pie menu on left + dynamic hotkey keycaps on right
                    let cx = 132.0 * s;
                    let cy = 133.0 * s;
                    let outer_r = 56.0 * s;
                    let inner_r = 22.0 * s;

                    if let (Ok(outer_geo), Ok(inner_geo)) = (
                        st.d2d.CreateEllipseGeometry(&D2D1_ELLIPSE {
                            point: D2D_POINT_2F { X: cx, Y: cy },
                            radiusX: outer_r,
                            radiusY: outer_r,
                        }),
                        st.d2d.CreateEllipseGeometry(&D2D1_ELLIPSE {
                            point: D2D_POINT_2F { X: cx, Y: cy },
                            radiusX: inner_r,
                            radiusY: inner_r,
                        }),
                    ) {
                        let geos = [Some(outer_geo.into()), Some(inner_geo.into())];
                        if let Ok(ring_geo) =
                            st.d2d.CreateGeometryGroup(D2D1_FILL_MODE_ALTERNATE, &geos)
                        {
                            let ring_fill =
                                rt.CreateSolidColorBrush(&c(56, 62, 76, 0.72), None).unwrap();
                            rt.FillGeometry(&ring_geo, &ring_fill, None);
                            rt.DrawGeometry(&ring_geo, &border, 1.0 * s, None);
                        }
                    }

                    // Center hub
                    let hub_fill = rt.CreateSolidColorBrush(&c(26, 28, 34, 0.98), None).unwrap();
                    rt.FillEllipse(
                        &D2D1_ELLIPSE {
                            point: D2D_POINT_2F { X: cx, Y: cy },
                            radiusX: 20.0 * s,
                            radiusY: 20.0 * s,
                        },
                        &hub_fill,
                    );
                    rt.DrawEllipse(
                        &D2D1_ELLIPSE {
                            point: D2D_POINT_2F { X: cx, Y: cy },
                            radiusX: 20.0 * s,
                            radiusY: 20.0 * s,
                        },
                        &subtle_border,
                        1.0 * s,
                        None,
                    );

                    // 5 slice icons around the ring, highlight slice 1 (top-right) with white droplet
                    let glyphs = ["\u{E72D}", "\u{E7F4}", "\u{E8A9}", "\u{E734}", "\u{E713}"];
                    let hover_slice = 1usize;
                    let label_r = 39.0 * s;
                    for (i, g) in glyphs.iter().enumerate() {
                        let a = 2.0 * PI * (i as f32) / (glyphs.len() as f32);
                        let gx = cx + label_r * a.sin();
                        let gy = cy - label_r * a.cos();
                        if i == hover_slice {
                            // Accent glow + white droplet
                            rt.FillEllipse(
                                &D2D1_ELLIPSE {
                                    point: D2D_POINT_2F { X: gx, Y: gy },
                                    radiusX: 19.0 * s,
                                    radiusY: 19.0 * s,
                                },
                                &accent_soft,
                            );
                            rt.FillEllipse(
                                &D2D1_ELLIPSE {
                                    point: D2D_POINT_2F { X: gx, Y: gy },
                                    radiusX: 15.0 * s,
                                    radiusY: 15.0 * s,
                                },
                                &white,
                            );
                        }
                        draw_text(
                            &rt,
                            g,
                            &st.glyph_fmt,
                            D2D_RECT_F {
                                left: gx - 12.0 * s,
                                top: gy - 12.0 * s,
                                right: gx + 12.0 * s,
                                bottom: gy + 12.0 * s,
                            },
                            if i == hover_slice { &dark } else { &white },
                        );
                    }

                    // Center dot + flick vector pointing toward hovered slice
                    let ha = 2.0 * PI * (hover_slice as f32) / (glyphs.len() as f32);
                    rt.FillEllipse(
                        &D2D1_ELLIPSE {
                            point: D2D_POINT_2F { X: cx, Y: cy },
                            radiusX: 3.5 * s,
                            radiusY: 3.5 * s,
                        },
                        &accent,
                    );
                    rt.DrawLine(
                        D2D_POINT_2F {
                            X: cx + 4.0 * s * ha.sin(),
                            Y: cy - 4.0 * s * ha.cos(),
                        },
                        D2D_POINT_2F {
                            X: cx + 22.0 * s * ha.sin(),
                            Y: cy - 22.0 * s * ha.cos(),
                        },
                        &accent,
                        2.0 * s,
                        None,
                    );

                    // Right side: hotkey keycaps
                    let parts: Vec<&str> = st.hotkey_label.split('+').collect();
                    let key_h = 34.0 * s;
                    let key_y = 92.0 * s;
                    let plus_w = 16.0 * s;
                    let widths: Vec<f32> = parts
                        .iter()
                        .map(|p| ((p.len() as f32 * 9.5) + 22.0).max(36.0) * s)
                        .collect();
                    let total_w: f32 =
                        widths.iter().sum::<f32>() + (parts.len().saturating_sub(1) as f32) * plus_w;
                    let mut kx = 224.0 * s + ((222.0 * s - total_w) / 2.0).max(0.0);
                    for (idx, (part, kw)) in parts.iter().zip(widths.iter()).enumerate() {
                        let sh_r = D2D_RECT_F {
                            left: kx,
                            top: key_y + 3.0 * s,
                            right: kx + *kw,
                            bottom: key_y + key_h + 3.0 * s,
                        };
                        rt.FillRoundedRectangle(
                            &D2D1_ROUNDED_RECT {
                                rect: sh_r,
                                radiusX: 7.0 * s,
                                radiusY: 7.0 * s,
                            },
                            &key_shadow,
                        );
                        let kr = D2D_RECT_F {
                            left: kx,
                            top: key_y,
                            right: kx + *kw,
                            bottom: key_y + key_h,
                        };
                        let krr = D2D1_ROUNDED_RECT {
                            rect: kr,
                            radiusX: 7.0 * s,
                            radiusY: 7.0 * s,
                        };
                        rt.FillRoundedRectangle(&krr, &key_bg);
                        rt.DrawRoundedRectangle(
                            &krr,
                            if idx + 1 == parts.len() {
                                &accent
                            } else {
                                &border
                            },
                            1.0 * s,
                            None,
                        );
                        draw_text(
                            &rt,
                            part,
                            &st.btn_fmt,
                            kr,
                            if idx + 1 == parts.len() {
                                &accent
                            } else {
                                &white
                            },
                        );
                        kx += *kw;
                        if idx + 1 < parts.len() {
                            draw_text(
                                &rt,
                                "+",
                                &st.center_sub_fmt,
                                D2D_RECT_F {
                                    left: kx,
                                    top: key_y,
                                    right: kx + plus_w,
                                    bottom: key_y + key_h,
                                },
                                &muted,
                            );
                            kx += plus_w;
                        }
                    }

                    draw_text(
                        &rt,
                        "Hold → Flick → Release",
                        &st.chip_fmt,
                        D2D_RECT_F {
                            left: 222.0 * s,
                            top: 138.0 * s,
                            right: 452.0 * s,
                            bottom: 158.0 * s,
                        },
                        &white,
                    );
                    draw_text(
                        &rt,
                        "or tap once & press 1–9",
                        &st.center_sub_fmt,
                        D2D_RECT_F {
                            left: 222.0 * s,
                            top: 158.0 * s,
                            right: 452.0 * s,
                            bottom: 178.0 * s,
                        },
                        &muted,
                    );
                }
                1 => {
                    // Drag-and-snap 3-monitor arrangement canvas + chips row
                    let m1 = D2D_RECT_F {
                        left: 105.0 * s,
                        top: 76.0 * s,
                        right: 223.0 * s,
                        bottom: 148.0 * s,
                    };
                    let m2 = D2D_RECT_F {
                        left: 227.0 * s,
                        top: 84.0 * s,
                        right: 329.0 * s,
                        bottom: 148.0 * s,
                    };
                    let m3 = D2D_RECT_F {
                        left: 333.0 * s,
                        top: 72.0 * s,
                        right: 383.0 * s,
                        bottom: 152.0 * s,
                    };

                    // Monitor 1 (Primary, accented)
                    let m1_rr = D2D1_ROUNDED_RECT {
                        rect: m1,
                        radiusX: 7.0 * s,
                        radiusY: 7.0 * s,
                    };
                    rt.FillRoundedRectangle(&m1_rr, &accent_soft);
                    rt.DrawRoundedRectangle(&m1_rr, &accent, 1.5 * s, None);
                    draw_text(
                        &rt,
                        "1  ★",
                        &st.btn_fmt,
                        D2D_RECT_F {
                            left: m1.left,
                            top: m1.top + 14.0 * s,
                            right: m1.right,
                            bottom: m1.top + 38.0 * s,
                        },
                        &accent,
                    );
                    draw_text(
                        &rt,
                        "Main · 4K",
                        &st.center_sub_fmt,
                        D2D_RECT_F {
                            left: m1.left,
                            top: m1.top + 38.0 * s,
                            right: m1.right,
                            bottom: m1.bottom - 8.0 * s,
                        },
                        &body_col,
                    );

                    // Monitor 2 (being dragged/snapped)
                    let m2_rr = D2D1_ROUNDED_RECT {
                        rect: m2,
                        radiusX: 7.0 * s,
                        radiusY: 7.0 * s,
                    };
                    rt.FillRoundedRectangle(&m2_rr, &chip_bg);
                    rt.DrawRoundedRectangle(&m2_rr, &border, 1.0 * s, None);
                    draw_text(
                        &rt,
                        "2",
                        &st.btn_fmt,
                        D2D_RECT_F {
                            left: m2.left,
                            top: m2.top + 10.0 * s,
                            right: m2.right,
                            bottom: m2.top + 34.0 * s,
                        },
                        &white,
                    );
                    draw_text(
                        &rt,
                        "↔ Drag & snap",
                        &st.center_sub_fmt,
                        D2D_RECT_F {
                            left: m2.left,
                            top: m2.top + 34.0 * s,
                            right: m2.right,
                            bottom: m2.bottom - 6.0 * s,
                        },
                        &muted,
                    );

                    // Monitor 3 (Portrait)
                    let m3_rr = D2D1_ROUNDED_RECT {
                        rect: m3,
                        radiusX: 7.0 * s,
                        radiusY: 7.0 * s,
                    };
                    rt.FillRoundedRectangle(&m3_rr, &chip_bg);
                    rt.DrawRoundedRectangle(&m3_rr, &border, 1.0 * s, None);
                    draw_text(
                        &rt,
                        "3",
                        &st.btn_fmt,
                        D2D_RECT_F {
                            left: m3.left,
                            top: m3.top + 16.0 * s,
                            right: m3.right,
                            bottom: m3.top + 42.0 * s,
                        },
                        &white,
                    );
                    draw_text(
                        &rt,
                        "90°",
                        &st.center_sub_fmt,
                        D2D_RECT_F {
                            left: m3.left,
                            top: m3.top + 42.0 * s,
                            right: m3.right,
                            bottom: m3.bottom - 10.0 * s,
                        },
                        &muted,
                    );

                    // Snap seam highlight between 1 and 2
                    rt.DrawLine(
                        D2D_POINT_2F {
                            X: 225.0 * s,
                            Y: 84.0 * s,
                        },
                        D2D_POINT_2F {
                            X: 225.0 * s,
                            Y: 148.0 * s,
                        },
                        &accent,
                        2.0 * s,
                        None,
                    );

                    // Feature chips along bottom of stage
                    let chips = [
                        ("1440p", false),
                        ("165 Hz", true),
                        ("↻ Rotate", false),
                        ("+ Save Preset", false),
                    ];
                    let chip_ws = [68.0, 68.0, 78.0, 106.0];
                    let mut cx = 72.0 * s;
                    let cy = 172.0 * s;
                    for ((label, active), cw) in chips.iter().zip(chip_ws.iter()) {
                        let cr = D2D_RECT_F {
                            left: cx,
                            top: cy,
                            right: cx + cw * s,
                            bottom: cy + 26.0 * s,
                        };
                        rt.FillRoundedRectangle(
                            &D2D1_ROUNDED_RECT {
                                rect: cr,
                                radiusX: 6.0 * s,
                                radiusY: 6.0 * s,
                            },
                            if *active { &accent } else { &chip_bg },
                        );
                        draw_text(
                            &rt,
                            label,
                            &st.chip_fmt,
                            cr,
                            if *active { &dark } else { &white },
                        );
                        cx += (cw + 8.0) * s;
                    }
                }
                2 => {
                    // Before (4K) -> After (Share Mode 1080p Amber) + 15s Safety badge
                    let left_card = D2D_RECT_F {
                        left: 44.0 * s,
                        top: 74.0 * s,
                        right: 214.0 * s,
                        bottom: 152.0 * s,
                    };
                    let right_card = D2D_RECT_F {
                        left: 274.0 * s,
                        top: 74.0 * s,
                        right: 444.0 * s,
                        bottom: 152.0 * s,
                    };

                    let lrr = D2D1_ROUNDED_RECT {
                        rect: left_card,
                        radiusX: 9.0 * s,
                        radiusY: 9.0 * s,
                    };
                    rt.FillRoundedRectangle(&lrr, &chip_bg);
                    rt.DrawRoundedRectangle(&lrr, &border, 1.0 * s, None);
                    draw_text(
                        &rt,
                        "Your Daily Setup",
                        &st.chip_fmt,
                        D2D_RECT_F {
                            left: left_card.left,
                            top: left_card.top + 14.0 * s,
                            right: left_card.right,
                            bottom: left_card.top + 36.0 * s,
                        },
                        &white,
                    );
                    draw_text(
                        &rt,
                        "4K / Ultrawide · 150% DPI",
                        &st.center_sub_fmt,
                        D2D_RECT_F {
                            left: left_card.left,
                            top: left_card.top + 40.0 * s,
                            right: left_card.right,
                            bottom: left_card.bottom - 12.0 * s,
                        },
                        &muted,
                    );

                    // Arrow in middle
                    draw_text(
                        &rt,
                        "⇄",
                        &st.btn_fmt,
                        D2D_RECT_F {
                            left: left_card.right,
                            top: left_card.top,
                            right: right_card.left,
                            bottom: left_card.bottom,
                        },
                        &amber,
                    );

                    // Right card (Share Mode active)
                    let rrr = D2D1_ROUNDED_RECT {
                        rect: right_card,
                        radiusX: 9.0 * s,
                        radiusY: 9.0 * s,
                    };
                    rt.FillRoundedRectangle(&rrr, &amber_soft);
                    rt.DrawRoundedRectangle(&rrr, &amber, 1.5 * s, None);
                    draw_text(
                        &rt,
                        "Share Mode",
                        &st.chip_fmt,
                        D2D_RECT_F {
                            left: right_card.left,
                            top: right_card.top + 14.0 * s,
                            right: right_card.right,
                            bottom: right_card.top + 36.0 * s,
                        },
                        &amber,
                    );
                    draw_text(
                        &rt,
                        "1920×1080 · 100% Scale",
                        &st.center_sub_fmt,
                        D2D_RECT_F {
                            left: right_card.left,
                            top: right_card.top + 40.0 * s,
                            right: right_card.right,
                            bottom: right_card.bottom - 12.0 * s,
                        },
                        &white,
                    );

                    // Bottom safety pill
                    let safe_r = D2D_RECT_F {
                        left: 102.0 * s,
                        top: 170.0 * s,
                        right: 386.0 * s,
                        bottom: 198.0 * s,
                    };
                    let safe_rr = D2D1_ROUNDED_RECT {
                        rect: safe_r,
                        radiusX: 8.0 * s,
                        radiusY: 8.0 * s,
                    };
                    rt.FillRoundedRectangle(&safe_rr, &green_soft);
                    rt.DrawRoundedRectangle(&safe_rr, &green, 1.0 * s, None);
                    draw_text(
                        &rt,
                        "✓  15s \"Keep changes?\" auto-revert safety",
                        &st.chip_fmt,
                        safe_r,
                        &green,
                    );
                }
                _ => {
                    // Step 3: Interactive Startup Mode selector + tray hint
                    draw_text(
                        &rt,
                        "Start with Windows",
                        &st.btn_fmt,
                        D2D_RECT_F {
                            left: 36.0 * s,
                            top: 68.0 * s,
                            right: (TUT_W - 36.0) * s,
                            bottom: 92.0 * s,
                        },
                        &white,
                    );

                    let (d1, d2) = delayed_pill_secs(st.default_delay_secs, st.autostart_mode);
                    let options = [
                        ("Off".to_string(), AutostartMode::Off),
                        ("Immediate".to_string(), AutostartMode::Immediate),
                        (format!("Delayed {d1}s"), AutostartMode::Delayed(d1)),
                        (format!("Delayed {d2}s"), AutostartMode::Delayed(d2)),
                    ];
                    let pill_w = 96.0 * s;
                    let gap = 8.0 * s;
                    let total_w = 4.0 * pill_w + 3.0 * gap;
                    let mut px = (TUT_W * s - total_w) / 2.0;
                    let py = 104.0 * s;
                    let ph = 36.0 * s;

                    for (label, mode) in options {
                        let pr = D2D_RECT_F {
                            left: px,
                            top: py,
                            right: px + pill_w,
                            bottom: py + ph,
                        };
                        let target = HitTarget::AutostartPill(mode);
                        let is_selected = st.autostart_mode == mode;
                        let is_hover = hover_target == Some(target);
                        let prr = D2D1_ROUNDED_RECT {
                            rect: pr,
                            radiusX: 8.0 * s,
                            radiusY: 8.0 * s,
                        };
                        rt.FillRoundedRectangle(
                            &prr,
                            if is_selected {
                                if is_hover {
                                    &accent_hover
                                } else {
                                    &accent
                                }
                            } else if is_hover {
                                &chip_hover
                            } else {
                                &chip_bg
                            },
                        );
                        if !is_selected {
                            rt.DrawRoundedRectangle(&prr, &subtle_border, 1.0 * s, None);
                        }
                        draw_text(
                            &rt,
                            &label,
                            &st.chip_fmt,
                            pr,
                            if is_selected { &dark } else { &white },
                        );
                        new_hits.push(HitZone { rect: pr, target });
                        px += pill_w + gap;
                    }

                    let status_hint = match st.autostart_mode {
                        AutostartMode::Off => "Manual launch only — won't run at sign-in.".to_string(),
                        AutostartMode::Immediate => {
                            "Launches immediately when you sign in to Windows.".to_string()
                        }
                        AutostartMode::Delayed(secs) => format!(
                            "Waits {secs}s after sign-in before registering tray & hotkey."
                        ),
                    };
                    draw_text(
                        &rt,
                        &status_hint,
                        &st.center_sub_fmt,
                        D2D_RECT_F {
                            left: 36.0 * s,
                            top: 152.0 * s,
                            right: (TUT_W - 36.0) * s,
                            bottom: 174.0 * s,
                        },
                        &accent,
                    );
                    draw_text(
                        &rt,
                        "Tip: Right-click tray icon → Start with Windows · Show Tutorial",
                        &st.center_sub_fmt,
                        D2D_RECT_F {
                            left: 36.0 * s,
                            top: 178.0 * s,
                            right: (TUT_W - 36.0) * s,
                            bottom: 200.0 * s,
                        },
                        &muted,
                    );
                }
            }

            // ---- Title & body copy ----
            let (title_str, body_str) = step_copy(step, &st.hotkey_label);
            draw_text(
                &rt,
                title_str,
                &st.title_fmt,
                D2D_RECT_F {
                    left: 24.0 * s,
                    top: 226.0 * s,
                    right: (TUT_W - 24.0) * s,
                    bottom: 256.0 * s,
                },
                &white,
            );
            draw_text(
                &rt,
                &body_str,
                &st.body_fmt,
                D2D_RECT_F {
                    left: 24.0 * s,
                    top: 258.0 * s,
                    right: (TUT_W - 24.0) * s,
                    bottom: 338.0 * s,
                },
                &body_col,
            );

            // ---- Footer divider & controls ----
            rt.DrawLine(
                D2D_POINT_2F {
                    X: 20.0 * s,
                    Y: 346.0 * s,
                },
                D2D_POINT_2F {
                    X: (TUT_W - 20.0) * s,
                    Y: 346.0 * s,
                },
                &subtle_border,
                1.0 * s,
                None,
            );

            // Left button: Skip (steps 0..2) or Open Panel (step 3)
            let left_r = D2D_RECT_F {
                left: 20.0 * s,
                top: 360.0 * s,
                right: if step + 1 == STEP_COUNT {
                    118.0 * s
                } else {
                    82.0 * s
                },
                bottom: 394.0 * s,
            };
            let left_hover = hover_target == Some(HitTarget::SkipOrPanelBtn);
            if left_hover || step + 1 == STEP_COUNT {
                rt.FillRoundedRectangle(
                    &D2D1_ROUNDED_RECT {
                        rect: left_r,
                        radiusX: 8.0 * s,
                        radiusY: 8.0 * s,
                    },
                    if left_hover { &chip_hover } else { &chip_bg },
                );
            }
            draw_text(
                &rt,
                if step + 1 == STEP_COUNT {
                    "Open Panel"
                } else {
                    "Skip"
                },
                &st.btn_fmt,
                left_r,
                if left_hover || step + 1 == STEP_COUNT {
                    &white
                } else {
                    &muted
                },
            );
            new_hits.push(HitZone {
                rect: left_r,
                target: HitTarget::SkipOrPanelBtn,
            });

            // Center step dots (clickable)
            let dot_y = 377.0 * s;
            let active_w = 18.0 * s;
            let dot_w = 7.0 * s;
            let dot_gap = 7.0 * s;
            let dots_total =
                active_w + ((STEP_COUNT - 1) as f32) * dot_w + ((STEP_COUNT - 1) as f32) * dot_gap;
            let mut dx = 197.0 * s - dots_total / 2.0;
            for i in 0..STEP_COUNT {
                let w_cur = if i == step { active_w } else { dot_w };
                let dr = D2D_RECT_F {
                    left: dx,
                    top: dot_y - 3.5 * s,
                    right: dx + w_cur,
                    bottom: dot_y + 3.5 * s,
                };
                let is_hover = hover_target == Some(HitTarget::StepDot(i));
                rt.FillRoundedRectangle(
                    &D2D1_ROUNDED_RECT {
                        rect: dr,
                        radiusX: 3.5 * s,
                        radiusY: 3.5 * s,
                    },
                    if i == step {
                        &accent
                    } else if is_hover {
                        &body_col
                    } else {
                        &chip_hover
                    },
                );
                // Slightly larger hit target for easy clicking
                new_hits.push(HitZone {
                    rect: D2D_RECT_F {
                        left: dr.left - 3.0 * s,
                        top: dr.top - 8.0 * s,
                        right: dr.right + 3.0 * s,
                        bottom: dr.bottom + 8.0 * s,
                    },
                    target: HitTarget::StepDot(i),
                });
                dx += w_cur + dot_gap;
            }

            // Right primary button: Next -> / Get Started
            let next_w = if step + 1 == STEP_COUNT { 114.0 } else { 88.0 };
            let next_r = D2D_RECT_F {
                left: (TUT_W - 20.0 - next_w) * s,
                top: 360.0 * s,
                right: (TUT_W - 20.0) * s,
                bottom: 394.0 * s,
            };
            let next_hover = hover_target == Some(HitTarget::NextOrDoneBtn);
            rt.FillRoundedRectangle(
                &D2D1_ROUNDED_RECT {
                    rect: next_r,
                    radiusX: 8.0 * s,
                    radiusY: 8.0 * s,
                },
                if next_hover { &accent_hover } else { &accent },
            );
            draw_text(
                &rt,
                if step + 1 == STEP_COUNT {
                    "Get Started"
                } else {
                    "Next →"
                },
                &st.btn_fmt,
                next_r,
                &dark,
            );
            new_hits.push(HitZone {
                rect: next_r,
                target: HitTarget::NextOrDoneBtn,
            });

            // Back button (steps 1..3)
            if step > 0 {
                let back_r = D2D_RECT_F {
                    left: next_r.left - 78.0 * s,
                    top: 360.0 * s,
                    right: next_r.left - 8.0 * s,
                    bottom: 394.0 * s,
                };
                let back_hover = hover_target == Some(HitTarget::BackBtn);
                rt.FillRoundedRectangle(
                    &D2D1_ROUNDED_RECT {
                        rect: back_r,
                        radiusX: 8.0 * s,
                        radiusY: 8.0 * s,
                    },
                    if back_hover { &chip_hover } else { &chip_bg },
                );
                draw_text(&rt, "Back", &st.btn_fmt, back_r, &white);
                new_hits.push(HitZone {
                    rect: back_r,
                    target: HitTarget::BackBtn,
                });
            }

            let _ = rt.EndDraw(None, None);

            let dst = POINT {
                x: st.x_px,
                y: st.y_px,
            };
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

        st.hits = new_hits;
    });
}

unsafe extern "system" fn tutorial_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_LBUTTONDOWN => {
            let x = (lparam.0 & 0xFFFF) as i16 as f32;
            let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as f32;
            let started_drag = ACTIVE_TUTORIAL.with(|cell| {
                let mut borrow = cell.borrow_mut();
                let Some(st) = borrow.as_mut() else {
                    return false;
                };
                // Allow dragging the window by its header area (if not clicking close button)
                let on_hit = st.hits.iter().any(|z| hit_rect(z.rect, x, y));
                if !on_hit && y <= 52.0 * st.s {
                    let mut cur = POINT::default();
                    let _ = GetCursorPos(&mut cur);
                    st.drag = Some(DragWin {
                        start_cursor: cur,
                        orig_x: st.x_px,
                        orig_y: st.y_px,
                    });
                    return true;
                }
                false
            });
            if started_drag {
                SetCapture(hwnd);
            }
            LRESULT(0)
        }
        WM_MOUSEMOVE => {
            let mut moved_win = false;
            let mut hover_changed = false;
            let x = (lparam.0 & 0xFFFF) as i16 as f32;
            let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as f32;

            ACTIVE_TUTORIAL.with(|cell| {
                let mut borrow = cell.borrow_mut();
                let Some(st) = borrow.as_mut() else {
                    return;
                };
                if let Some(d) = &st.drag {
                    let mut cur = POINT::default();
                    let _ = GetCursorPos(&mut cur);
                    let nx = d.orig_x + (cur.x - d.start_cursor.x);
                    let ny = d.orig_y + (cur.y - d.start_cursor.y);
                    if nx != st.x_px || ny != st.y_px {
                        st.x_px = nx;
                        st.y_px = ny;
                        moved_win = true;
                    }
                    return;
                }
                let next_hover = st.hits.iter().position(|z| hit_rect(z.rect, x, y));
                if next_hover != st.hover_idx {
                    st.hover_idx = next_hover;
                    hover_changed = true;
                }
            });

            if moved_win || hover_changed {
                render_tutorial();
            }
            LRESULT(0)
        }
        WM_LBUTTONUP => {
            let was_dragging = ACTIVE_TUTORIAL.with(|cell| {
                cell.borrow_mut()
                    .as_mut()
                    .and_then(|st| st.drag.take())
                    .is_some()
            });
            if was_dragging {
                let _ = ReleaseCapture();
                return LRESULT(0);
            }

            let x = (lparam.0 & 0xFFFF) as i16 as f32;
            let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as f32;

            enum Outcome {
                None,
                Rerender,
                Finish(TutorialAction),
                SetAutostart(AutostartMode),
            }

            let outcome = ACTIVE_TUTORIAL.with(|cell| {
                let mut borrow = cell.borrow_mut();
                let Some(st) = borrow.as_mut() else {
                    return Outcome::None;
                };
                let target = st
                    .hits
                    .iter()
                    .find(|z| hit_rect(z.rect, x, y))
                    .map(|z| z.target);
                match target {
                    Some(HitTarget::CloseBtn) => Outcome::Finish(TutorialAction::Closed),
                    Some(HitTarget::SkipOrPanelBtn) => {
                        if st.step + 1 == STEP_COUNT {
                            Outcome::Finish(TutorialAction::OpenPanel)
                        } else {
                            Outcome::Finish(TutorialAction::Closed)
                        }
                    }
                    Some(HitTarget::BackBtn) => {
                        if st.step > 0 {
                            st.step -= 1;
                            st.hover_idx = None;
                            Outcome::Rerender
                        } else {
                            Outcome::None
                        }
                    }
                    Some(HitTarget::NextOrDoneBtn) => {
                        if st.step + 1 < STEP_COUNT {
                            st.step += 1;
                            st.hover_idx = None;
                            Outcome::Rerender
                        } else {
                            Outcome::Finish(TutorialAction::Closed)
                        }
                    }
                    Some(HitTarget::StepDot(idx)) => {
                        if idx < STEP_COUNT && idx != st.step {
                            st.step = idx;
                            st.hover_idx = None;
                            Outcome::Rerender
                        } else {
                            Outcome::None
                        }
                    }
                    Some(HitTarget::AutostartPill(mode)) => Outcome::SetAutostart(mode),
                    None => Outcome::None,
                }
            });

            match outcome {
                Outcome::None => {}
                Outcome::Rerender => render_tutorial(),
                Outcome::Finish(act) => finish_tutorial(act),
                Outcome::SetAutostart(mode) => {
                    let cb_opt = ACTIVE_TUTORIAL.with(|cell| {
                        cell.borrow_mut()
                            .as_mut()
                            .and_then(|st| st.on_action.take())
                    });
                    if let Some(mut cb) = cb_opt {
                        cb(TutorialAction::SetAutostart(mode));
                        ACTIVE_TUTORIAL.with(|cell| {
                            if let Some(st) = cell.borrow_mut().as_mut() {
                                st.on_action = Some(cb);
                                st.autostart_mode = get_autostart_mode();
                            }
                        });
                        render_tutorial();
                    }
                }
            }
            LRESULT(0)
        }
        WM_KEYDOWN => {
            let vk = wparam.0 as u32;
            match vk {
                0x1B => {
                    // Esc
                    finish_tutorial(TutorialAction::Closed);
                }
                0x25 => {
                    // Left arrow
                    let changed = ACTIVE_TUTORIAL.with(|cell| {
                        if let Some(st) = cell.borrow_mut().as_mut() {
                            if st.step > 0 {
                                st.step -= 1;
                                st.hover_idx = None;
                                return true;
                            }
                        }
                        false
                    });
                    if changed {
                        render_tutorial();
                    }
                }
                0x27 | 0x0D | 0x20 => {
                    // Right arrow / Enter / Space
                    let mut done = false;
                    let mut changed = false;
                    ACTIVE_TUTORIAL.with(|cell| {
                        if let Some(st) = cell.borrow_mut().as_mut() {
                            if st.step + 1 < STEP_COUNT {
                                st.step += 1;
                                st.hover_idx = None;
                                changed = true;
                            } else {
                                done = true;
                            }
                        }
                    });
                    if done {
                        finish_tutorial(TutorialAction::Closed);
                    } else if changed {
                        render_tutorial();
                    }
                }
                _ => {}
            }
            LRESULT(0)
        }
        WM_NCDESTROY => LRESULT(0),
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}
