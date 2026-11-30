//! Window icon, loaded from the exe's own resource (see `build.rs`).
//!
//! The icon is compiled into the PE as RT_GROUP_ICON id 1 / RT_ICON id 1..n, so
//! Explorer, taskbar pins and this window all read the same bytes.

use windows::core::PCWSTR;
use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::WindowsAndMessaging::{
    LoadImageW, SendMessageW, HICON, ICON_BIG, ICON_SMALL, IMAGE_ICON, LR_DEFAULTCOLOR, WM_SETICON,
};

/// Resource id of the RT_GROUP_ICON written by `build.rs`.
const GROUP_ID: PCWSTR = PCWSTR(1 as *const u16);

/// Largest icon at the requested pixel size, or the system default when 0.
pub unsafe fn load(size: i32) -> Option<HICON> {
    let instance = GetModuleHandleW(None).ok()?;
    LoadImageW(
        windows::Win32::Foundation::HINSTANCE(instance.0),
        GROUP_ID,
        IMAGE_ICON,
        size,
        size,
        LR_DEFAULTCOLOR,
    )
    .ok()
    .map(|h| HICON(h.0))
}

pub unsafe fn apply(hwnd: HWND, big: Option<HICON>, small: Option<HICON>) {
    if let Some(icon) = big {
        SendMessageW(hwnd, WM_SETICON, WPARAM(ICON_BIG as usize), LPARAM(icon.0 as isize));
    }
    if let Some(icon) = small {
        SendMessageW(
            hwnd,
            WM_SETICON,
            WPARAM(ICON_SMALL as usize),
            LPARAM(icon.0 as isize),
        );
    }
}
