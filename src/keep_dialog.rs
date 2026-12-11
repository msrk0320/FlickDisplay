use std::cell::RefCell;
use windows::core::w;
use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, POINT, RECT, SIZE, WPARAM};
use windows::Win32::Graphics::Direct2D::Common::{
    D2D1_ALPHA_MODE_PREMULTIPLIED, D2D1_COLOR_F, D2D1_PIXEL_FORMAT, D2D_RECT_F,
};
use windows::Win32::Graphics::Direct2D::{
    D2D1CreateFactory, ID2D1DCRenderTarget, ID2D1Factory, D2D1_FACTORY_TYPE_SINGLE_THREADED,
    D2D1_RENDER_TARGET_PROPERTIES, D2D1_RENDER_TARGET_TYPE_DEFAULT, D2D1_ROUNDED_RECT,
};
use windows::Win32::Graphics::DirectWrite::{
    DWriteCreateFactory, IDWriteFactory, DWRITE_FACTORY_TYPE_SHARED, DWRITE_FONT_STRETCH_NORMAL,
    DWRITE_FONT_STYLE_NORMAL, DWRITE_FONT_WEIGHT_NORMAL, DWRITE_FONT_WEIGHT_SEMI_BOLD,
    DWRITE_PARAGRAPH_ALIGNMENT_CENTER, DWRITE_TEXT_ALIGNMENT_CENTER, DWRITE_TEXT_ALIGNMENT_LEADING,
};
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;
use windows::Win32::Graphics::Gdi::{
    CreateCompatibleDC, CreateDIBSection, DeleteDC, DeleteObject, GetDC, GetMonitorInfoW,
    MonitorFromPoint, ReleaseDC, SelectObject, AC_SRC_ALPHA, AC_SRC_OVER, BITMAPINFO,
    BITMAPINFOHEADER, BI_RGB, BLENDFUNCTION, DIB_RGB_COLORS, MONITORINFO, MONITOR_DEFAULTTOPRIMARY,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetMessageW, KillTimer,
    LoadCursorW, RegisterClassW, SetForegroundWindow, SetTimer, ShowWindow, TranslateMessage,
    UpdateLayeredWindow, CS_HREDRAW, CS_VREDRAW, IDC_ARROW, MSG, SW_SHOW, ULW_ALPHA, WM_KEYDOWN,
    WM_LBUTTONUP, WM_MOUSEMOVE, WM_TIMER, WNDCLASSW, WS_EX_LAYERED, WS_EX_TOOLWINDOW,
    WS_EX_TOPMOST, WS_POPUP,
};

const KEEP_W: f32 = 316.0;
const KEEP_H: f32 = 132.0;
const KEEP_TIMER_ID: usize = 88;

struct KeepState {
    hwnd: HWND,
    w_px: i32,
    h_px: i32,
    x_px: i32,
    y_px: i32,
    s: f32,
    secs_left: u32,
    hover_btn: i32, // 0 = none, 1 = keep, 2 = revert
    done: bool,
    kept: bool,
    d2d: ID2D1Factory,
    dwrite: IDWriteFactory,
}

thread_local! {
    static KEEP_STATE: RefCell<Option<KeepState>> = const { RefCell::new(None) };
    static KEEP_REG: RefCell<bool> = const { RefCell::new(false) };
}

fn c(r: u8, g: u8, b: u8, a: f32) -> D2D1_COLOR_F {
    D2D1_COLOR_F {
        r: r as f32 / 255.0,
        g: g as f32 / 255.0,
        b: b as f32 / 255.0,
        a,
    }
}

/// Modal custom-rendered "Keep these settings?" dialog with automatic countdown revert.
pub fn show_keep_dialog(timeout_secs: u32) -> bool {
    unsafe {
        let Ok(hinst) = GetModuleHandleW(None) else {
            return false;
        };
        KEEP_REG.with(|reg| {
            if !*reg.borrow() {
                let wc = WNDCLASSW {
                    style: CS_HREDRAW | CS_VREDRAW,
                    lpfnWndProc: Some(keep_wnd_proc),
                    hInstance: hinst.into(),
                    hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
                    lpszClassName: w!("FlickDisplayKeepClass"),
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
        let w_px = (KEEP_W * s).round() as i32;
        let h_px = (KEEP_H * s).round() as i32;
        let x_px = work.left + (work.right - work.left - w_px) / 2;
        let y_px = work.top + (work.bottom - work.top - h_px) / 2;

        let Ok(d2d) = D2D1CreateFactory::<ID2D1Factory>(D2D1_FACTORY_TYPE_SINGLE_THREADED, None) else {
            return false;
        };
        let Ok(dwrite) = DWriteCreateFactory::<IDWriteFactory>(DWRITE_FACTORY_TYPE_SHARED) else {
            return false;
        };

        let Ok(hwnd) = CreateWindowExW(
            WS_EX_LAYERED | WS_EX_TOPMOST | WS_EX_TOOLWINDOW,
            w!("FlickDisplayKeepClass"),
            w!("Keep display settings?"),
            WS_POPUP,
            x_px,
            y_px,
            w_px,
            h_px,
            None,
            None,
            Some(hinst.into()),
            None,
        ) else {
            return false;
        };

        KEEP_STATE.with(|cell| {
            *cell.borrow_mut() = Some(KeepState {
                hwnd,
                w_px,
                h_px,
                x_px,
                y_px,
                s,
                secs_left: timeout_secs.max(3),
                hover_btn: 0,
                done: false,
                kept: false,
                d2d,
                dwrite,
            });
        });

        render_keep();
        let _ = ShowWindow(hwnd, SW_SHOW);
        let _ = SetForegroundWindow(hwnd);
        SetTimer(Some(hwnd), KEEP_TIMER_ID, 1000, None);

        let mut msg = MSG::default();
        loop {
            let finished = KEEP_STATE.with(|cell| cell.borrow().as_ref().map(|s| s.done).unwrap_or(true));
            if finished {
                break;
            }
            let r = GetMessageW(&mut msg, None, 0, 0);
            if r.0 <= 0 {
                break;
            }
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }

        let _ = KillTimer(Some(hwnd), KEEP_TIMER_ID);
        let _ = DestroyWindow(hwnd);
        KEEP_STATE
            .with(|cell| cell.borrow_mut().take().map(|s| s.kept).unwrap_or(false))
    }
}

fn btn_rects(s: f32) -> (D2D_RECT_F, D2D_RECT_F) {
    let keep = D2D_RECT_F {
        left: 20.0 * s,
        top: 76.0 * s,
        right: 152.0 * s,
        bottom: 112.0 * s,
    };
    let revert = D2D_RECT_F {
        left: 164.0 * s,
        top: 76.0 * s,
        right: 296.0 * s,
        bottom: 112.0 * s,
    };
    (keep, revert)
}

fn hit_rect(r: D2D_RECT_F, x: f32, y: f32) -> bool {
    x >= r.left && x <= r.right && y >= r.top && y <= r.bottom
}

fn render_keep() {
    KEEP_STATE.with(|cell| {
        let borrow = cell.borrow();
        let Some(st) = borrow.as_ref() else {
            return;
        };
        let w = st.w_px;
        let h = st.h_px;
        let s = st.s;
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

            let title_fmt = st.dwrite.CreateTextFormat(
                w!("Segoe UI"),
                None,
                DWRITE_FONT_WEIGHT_SEMI_BOLD,
                DWRITE_FONT_STYLE_NORMAL,
                DWRITE_FONT_STRETCH_NORMAL,
                16.0 * s,
                w!("en-us"),
            ).unwrap();
            let _ = title_fmt.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_LEADING);

            let sub_fmt = st.dwrite.CreateTextFormat(
                w!("Segoe UI"),
                None,
                DWRITE_FONT_WEIGHT_NORMAL,
                DWRITE_FONT_STYLE_NORMAL,
                DWRITE_FONT_STRETCH_NORMAL,
                12.5 * s,
                w!("en-us"),
            ).unwrap();

            let btn_fmt = st.dwrite.CreateTextFormat(
                w!("Segoe UI"),
                None,
                DWRITE_FONT_WEIGHT_SEMI_BOLD,
                DWRITE_FONT_STYLE_NORMAL,
                DWRITE_FONT_STRETCH_NORMAL,
                13.0 * s,
                w!("en-us"),
            ).unwrap();
            let _ = btn_fmt.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_CENTER);
            let _ = btn_fmt.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER);

            rt.BeginDraw();
            rt.Clear(Some(&c(0, 0, 0, 0.0)));

            let bg_rect = D2D1_ROUNDED_RECT {
                rect: D2D_RECT_F {
                    left: 1.0 * s,
                    top: 1.0 * s,
                    right: (KEEP_W - 1.0) * s,
                    bottom: (KEEP_H - 1.0) * s,
                },
                radiusX: 12.0 * s,
                radiusY: 12.0 * s,
            };
            let bg = rt.CreateSolidColorBrush(&c(32, 33, 38, 0.96), None).unwrap();
            let border = rt.CreateSolidColorBrush(&c(255, 255, 255, 0.16), None).unwrap();
            rt.FillRoundedRectangle(&bg_rect, &bg);
            rt.DrawRoundedRectangle(&bg_rect, &border, 1.0 * s, None);

            let white = rt.CreateSolidColorBrush(&c(244, 244, 246, 1.0), None).unwrap();
            let muted = rt.CreateSolidColorBrush(&c(168, 172, 180, 1.0), None).unwrap();
            let dark = rt.CreateSolidColorBrush(&c(14, 15, 18, 1.0), None).unwrap();

            let title: Vec<u16> = "Keep these display settings?".encode_utf16().collect();
            rt.DrawText(
                &title,
                &title_fmt,
                &D2D_RECT_F { left: 20.0 * s, top: 18.0 * s, right: 296.0 * s, bottom: 42.0 * s },
                &white,
                windows::Win32::Graphics::Direct2D::D2D1_DRAW_TEXT_OPTIONS_NONE,
                windows::Win32::Graphics::DirectWrite::DWRITE_MEASURING_MODE_NATURAL,
            );

            let sub_str = format!("Reverting automatically in {} seconds", st.secs_left);
            let sub: Vec<u16> = sub_str.encode_utf16().collect();
            rt.DrawText(
                &sub,
                &sub_fmt,
                &D2D_RECT_F { left: 20.0 * s, top: 44.0 * s, right: 296.0 * s, bottom: 66.0 * s },
                &muted,
                windows::Win32::Graphics::Direct2D::D2D1_DRAW_TEXT_OPTIONS_NONE,
                windows::Win32::Graphics::DirectWrite::DWRITE_MEASURING_MODE_NATURAL,
            );

            let (keep_r, rev_r) = btn_rects(s);
            let keep_col = if st.hover_btn == 1 { c(102, 208, 255, 1.0) } else { c(76, 194, 255, 1.0) };
            let keep_brush = rt.CreateSolidColorBrush(&keep_col, None).unwrap();
            rt.FillRoundedRectangle(&D2D1_ROUNDED_RECT { rect: keep_r, radiusX: 8.0 * s, radiusY: 8.0 * s }, &keep_brush);

            let rev_col = if st.hover_btn == 2 { c(66, 68, 76, 1.0) } else { c(52, 54, 62, 1.0) };
            let rev_brush = rt.CreateSolidColorBrush(&rev_col, None).unwrap();
            rt.FillRoundedRectangle(&D2D1_ROUNDED_RECT { rect: rev_r, radiusX: 8.0 * s, radiusY: 8.0 * s }, &rev_brush);

            let keep_t: Vec<u16> = "Keep".encode_utf16().collect();
            let rev_t: Vec<u16> = "Revert".encode_utf16().collect();
            rt.DrawText(&keep_t, &btn_fmt, &keep_r, &dark, windows::Win32::Graphics::Direct2D::D2D1_DRAW_TEXT_OPTIONS_NONE, windows::Win32::Graphics::DirectWrite::DWRITE_MEASURING_MODE_NATURAL);
            rt.DrawText(&rev_t, &btn_fmt, &rev_r, &white, windows::Win32::Graphics::Direct2D::D2D1_DRAW_TEXT_OPTIONS_NONE, windows::Win32::Graphics::DirectWrite::DWRITE_MEASURING_MODE_NATURAL);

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

unsafe extern "system" fn keep_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_TIMER if wparam.0 == KEEP_TIMER_ID => {
            let mut need_render = false;
            KEEP_STATE.with(|cell| {
                if let Some(st) = cell.borrow_mut().as_mut() {
                    if st.secs_left <= 1 {
                        st.done = true;
                        st.kept = false;
                    } else {
                        st.secs_left -= 1;
                        need_render = true;
                    }
                }
            });
            if need_render {
                render_keep();
            }
            LRESULT(0)
        }
        WM_MOUSEMOVE => {
            let x = (lparam.0 & 0xFFFF) as i16 as f32;
            let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as f32;
            let changed = KEEP_STATE.with(|cell| {
                let mut borrow = cell.borrow_mut();
                let Some(st) = borrow.as_mut() else {
                    return false;
                };
                let (kr, rr) = btn_rects(st.s);
                let h = if hit_rect(kr, x, y) {
                    1
                } else if hit_rect(rr, x, y) {
                    2
                } else {
                    0
                };
                if h != st.hover_btn {
                    st.hover_btn = h;
                    return true;
                }
                false
            });
            if changed {
                render_keep();
            }
            LRESULT(0)
        }
        WM_LBUTTONUP => {
            let x = (lparam.0 & 0xFFFF) as i16 as f32;
            let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as f32;
            KEEP_STATE.with(|cell| {
                if let Some(st) = cell.borrow_mut().as_mut() {
                    let (kr, rr) = btn_rects(st.s);
                    if hit_rect(kr, x, y) {
                        st.kept = true;
                        st.done = true;
                    } else if hit_rect(rr, x, y) {
                        st.kept = false;
                        st.done = true;
                    }
                }
            });
            LRESULT(0)
        }
        WM_KEYDOWN => {
            let vk = wparam.0 as u32;
            if vk == 0x0D {
                // Enter -> Keep
                KEEP_STATE.with(|cell| {
                    if let Some(st) = cell.borrow_mut().as_mut() {
                        st.kept = true;
                        st.done = true;
                    }
                });
            } else if vk == 0x1B {
                // Esc -> Revert
                KEEP_STATE.with(|cell| {
                    if let Some(st) = cell.borrow_mut().as_mut() {
                        st.kept = false;
                        st.done = true;
                    }
                });
            }
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}
