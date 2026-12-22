//! The pill window and its message loop.

use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    GetMonitorInfoW, MONITOR_DEFAULTTOPRIMARY, MONITORINFO, MonitorFromPoint, ValidateRect,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::HiDpi::{
    DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, GetDpiForMonitor, MDT_EFFECTIVE_DPI,
    SetProcessDpiAwarenessContext,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DispatchMessageW, GetMessageW, IDC_ARROW, LoadCursorW,
    MA_NOACTIVATE, MSG, PostQuitMessage, RegisterClassExW, SW_SHOWNOACTIVATE, ShowWindow,
    WM_DESTROY, WM_MOUSEACTIVATE, WM_PAINT, WNDCLASSEXW, WS_EX_NOACTIVATE,
    WS_EX_NOREDIRECTIONBITMAP, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP,
};
use windows::core::{Error, Result, w};

use crate::render::Renderer;

const PILL_WIDTH: f32 = 200.0;
const PILL_HEIGHT: f32 = 32.0;

/// Converts DIP to physical pixels.
pub(crate) fn to_px(dip: f32, dpi: u32) -> i32 {
    (dip * dpi as f32 / 96.0).round() as i32
}

/// Window rectangle of the pill: centred on the top edge of `monitor`.
fn pill_rect(monitor: RECT, dpi: u32) -> RECT {
    let width = to_px(PILL_WIDTH, dpi);
    let left = monitor.left + (monitor.right - monitor.left - width) / 2;
    RECT {
        left,
        top: monitor.top,
        right: left + width,
        bottom: monitor.top + to_px(PILL_HEIGHT, dpi),
    }
}

/// Creates the pill window and runs the message loop until the window closes.
/// Renders in software (WARP) to stay within the RAM limit; `--hardware` on the
/// command line uses the GPU. See `docs/measurements.md`.
pub fn run() -> Result<()> {
    let warp = !std::env::args_os().any(|arg| arg == "--hardware");

    // SAFETY: plain Win32 calls on the UI thread; every pointer passed refers to
    // a local that outlives the call.
    unsafe {
        SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2)?;

        let monitor = MonitorFromPoint(POINT::default(), MONITOR_DEFAULTTOPRIMARY);
        let mut info = MONITORINFO {
            cbSize: size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        GetMonitorInfoW(monitor, &mut info).ok()?;
        let (mut dpi, mut dpi_y) = (96, 96);
        GetDpiForMonitor(monitor, MDT_EFFECTIVE_DPI, &mut dpi, &mut dpi_y)?;
        let rect = pill_rect(info.rcMonitor, dpi);

        let instance = GetModuleHandleW(None)?;
        let class = WNDCLASSEXW {
            cbSize: size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(wnd_proc),
            hInstance: instance.into(),
            hCursor: LoadCursorW(None, IDC_ARROW)?,
            lpszClassName: w!("NotchlyPill"),
            ..Default::default()
        };
        if RegisterClassExW(&class) == 0 {
            return Err(Error::from_thread());
        }
        let hwnd = CreateWindowExW(
            WS_EX_NOREDIRECTIONBITMAP | WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
            class.lpszClassName,
            w!("Notchly"),
            WS_POPUP,
            rect.left,
            rect.top,
            rect.right - rect.left,
            rect.bottom - rect.top,
            None,
            None,
            Some(instance.into()),
            None,
        )?;

        // Held until the loop ends: dropping it removes the composition tree.
        let mut renderer = Renderer::new(hwnd, dpi, warp)?;
        renderer.draw_pill()?;
        let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);

        let mut msg = MSG::default();
        loop {
            match GetMessageW(&mut msg, None, 0, 0).0 {
                0 => return Ok(()),
                -1 => return Err(Error::from_thread()),
                _ => {
                    DispatchMessageW(&msg);
                }
            }
        }
    }
}

unsafe extern "system" fn wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    // SAFETY: called by the system with a valid window handle.
    unsafe {
        match msg {
            WM_MOUSEACTIVATE => LRESULT(MA_NOACTIVATE as isize),
            // The swap chain keeps its content; there is nothing to repaint.
            WM_PAINT => {
                let _ = ValidateRect(Some(hwnd), None);
                LRESULT(0)
            }
            WM_DESTROY => {
                PostQuitMessage(0);
                LRESULT(0)
            }
            _ => DefWindowProcW(hwnd, msg, wparam, lparam),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn to_px_scales_by_dpi() {
        assert_eq!(to_px(200.0, 96), 200);
        assert_eq!(to_px(200.0, 144), 300);
        assert_eq!(to_px(32.0, 120), 40);
    }

    #[test]
    fn pill_rect_is_centred_on_the_top_edge() {
        let monitor = RECT {
            left: -1920,
            top: 100,
            right: 0,
            bottom: 1180,
        };
        let rect = pill_rect(monitor, 144);
        assert_eq!(
            (rect.left, rect.top, rect.right, rect.bottom),
            (-1110, 100, -810, 148)
        );
    }
}
