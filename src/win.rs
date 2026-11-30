//! Small Win32 helpers: wide strings, DPI-correct client geometry, misc.

use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{HWND, POINT, RECT};
use windows::Win32::Graphics::Gdi::ClientToScreen;
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::WindowsAndMessaging::{GetClientRect, GetWindowRect};

pub fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

/// Dots per pixel factor for the window's monitor (1.0 at 96 DPI).
pub unsafe fn dpi_scale(hwnd: HWND) -> f64 {
    let dpi = GetDpiForWindow(hwnd);
    if dpi == 0 {
        1.0
    } else {
        dpi as f64 / 96.0
    }
}

/// Client area size in physical pixels.
pub unsafe fn client_px(hwnd: HWND) -> (u32, u32) {
    let mut rc = RECT::default();
    let _ = GetClientRect(hwnd, &mut rc);
    (
        (rc.right - rc.left).max(0) as u32,
        (rc.bottom - rc.top).max(0) as u32,
    )
}

/// Client area size in DIPs.
pub unsafe fn client_dips(hwnd: HWND) -> (f64, f64) {
    let (w, h) = client_px(hwnd);
    let s = dpi_scale(hwnd);
    (w as f64 / s, h as f64 / s)
}

/// Cursor position relative to the client area, in DIPs.
pub unsafe fn cursor_dips(hwnd: HWND) -> (f64, f64) {
    let mut p = POINT::default();
    let _ = windows::Win32::UI::WindowsAndMessaging::GetCursorPos(&mut p);
    let _ = ClientToScreen(hwnd, &mut p);
    let s = dpi_scale(hwnd);
    (p.x as f64 / s, p.y as f64 / s)
}

pub unsafe fn window_rect(hwnd: HWND) -> RECT {
    let mut rc = RECT::default();
    let _ = GetWindowRect(hwnd, &mut rc);
    rc
}

pub const APP_CLASS: PCWSTR = w!("OboPhotoViewerWindow");
pub const APP_TITLE: PCWSTR = w!("Obo Photo Viewer");
