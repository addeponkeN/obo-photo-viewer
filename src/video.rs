//! Video playback through Media Foundation (mfplay).
//!
//! mfplay renders into a HWND it owns, so playback gets its own child window
//! that sits over our client area. When a video is closed the child is
//! destroyed, which cleanly removes Media Foundation's composition visual from
//! our main window.
//!
//! Looping is done by polling playback position rather than by implementing the
//! COM callback interface: one less thing to keep alive, and a 100 ms poll costs
//! nothing while a video is on screen.

use windows::core::{w, HSTRING, PCWSTR, PROPVARIANT};
use windows::Win32::Foundation::{BOOL, HWND, LPARAM};
use windows::Win32::Media::MediaFoundation::{
    IMFPMediaPlayer, MFPCreateMediaPlayer, MFP_OPTION_NONE, MFP_POSITIONTYPE_100NS,
    MFVideoARMode_PreservePicture,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DestroyWindow, SetWindowPos, CS_HREDRAW, CS_VREDRAW, HMENU, SWP_NOACTIVATE,
    SWP_NOZORDER, WNDCLASSW, WS_CHILD, WS_CLIPSIBLINGS, WS_VISIBLE,
};

pub struct VideoPlayer {
    player: IMFPMediaPlayer,
    host: HWND,
}

fn pv_u64(pv: &PROPVARIANT) -> Option<u64> {
    u64::try_from(pv).ok()
}

unsafe extern "system" fn host_wndproc(
    hwnd: HWND,
    msg: u32,
    wp: windows::Win32::Foundation::WPARAM,
    lp: LPARAM,
) -> windows::Win32::Foundation::LRESULT {
    windows::Win32::UI::WindowsAndMessaging::DefWindowProcW(hwnd, msg, wp, lp)
}

unsafe fn create_host(parent: HWND) -> Option<HWND> {
    let class = w!("OboPhotoViewerVideo");
    let cursor = windows::Win32::UI::WindowsAndMessaging::LoadCursorW(
        None,
        windows::Win32::UI::WindowsAndMessaging::IDC_ARROW,
    )
    .ok()?;

    let wc = WNDCLASSW {
        style: CS_HREDRAW | CS_VREDRAW,
        lpfnWndProc: Some(host_wndproc),
        lpszClassName: class,
        hCursor: cursor,
        ..Default::default()
    };
    windows::Win32::UI::WindowsAndMessaging::RegisterClassW(&wc);

    let mut rc = windows::Win32::Foundation::RECT::default();
    let _ = windows::Win32::UI::WindowsAndMessaging::GetClientRect(parent, &mut rc);

    CreateWindowExW(
        windows::Win32::UI::WindowsAndMessaging::WINDOW_EX_STYLE(
            windows::Win32::UI::WindowsAndMessaging::WS_EX_TRANSPARENT.0
                | windows::Win32::UI::WindowsAndMessaging::WS_EX_NOACTIVATE.0,
        ),
        class,
        w!(""),
        WS_CHILD | WS_VISIBLE | WS_CLIPSIBLINGS,
        0,
        0,
        rc.right.max(1),
        rc.bottom.max(1),
        parent,
        HMENU::default(),
        None,
        None,
    )
    .ok()
}

impl VideoPlayer {
    pub fn open(parent: HWND, path: &str) -> Result<Self, String> {
        unsafe {
            let host = create_host(parent).ok_or_else(|| "cannot create video window".to_string())?;

            let mut player: Option<IMFPMediaPlayer> = None;
            let created = MFPCreateMediaPlayer(
                PCWSTR::null(),
                BOOL(0),
                MFP_OPTION_NONE,
                None,
                host,
                Some(&mut player),
            );

            let player = match created {
                Ok(()) => player.ok_or_else(|| "mfplay returned no player".to_string())?,
                Err(e) => {
                    let _ = DestroyWindow(host);
                    return Err(format!("mfplay: {e}"));
                }
            };

            let url = HSTRING::from(path);
            let mut item = None;
            if let Err(e) = player.CreateMediaItemFromURL(&url, true, 0, Some(&mut item)) {
                let _ = DestroyWindow(host);
                return Err(format!("cannot open video: {e}"));
            }
            let Some(item) = item else {
                let _ = DestroyWindow(host);
                return Err("no media item".into());
            };

            if let Err(e) = player.SetMediaItem(&item) {
                let _ = DestroyWindow(host);
                return Err(format!("set media item: {e}"));
            }

            let _ = player.SetAspectRatioMode(MFVideoARMode_PreservePicture.0 as u32);
            let _ = player.SetMute(true);
            if let Err(e) = player.Play() {
                let _ = DestroyWindow(host);
                return Err(format!("play: {e}"));
            }

            Ok(Self { player, host })
        }
    }

    pub fn resize(&self, parent: HWND) {
        unsafe {
            let mut rc = windows::Win32::Foundation::RECT::default();
            let _ = windows::Win32::UI::WindowsAndMessaging::GetClientRect(parent, &mut rc);
            let _ = SetWindowPos(
                self.host,
                None,
                0,
                0,
                rc.right.max(1),
                rc.bottom.max(1),
                SWP_NOZORDER | SWP_NOACTIVATE,
            );
        }
    }

    /// True when playback is within ~60 ms of the end (or already finished).
    pub fn near_end(&self) -> bool {
        unsafe {
            let duration = self
                .player
                .GetDuration(&MFP_POSITIONTYPE_100NS)
                .ok()
                .and_then(|pv| pv_u64(&pv));
            let position = self
                .player
                .GetPosition(&MFP_POSITIONTYPE_100NS)
                .ok()
                .and_then(|pv| pv_u64(&pv));
            match (duration, position) {
                (Some(total), Some(pos)) if total > 0 => pos.saturating_add(600_000) >= total,
                _ => false,
            }
        }
    }

    pub fn restart(&self) {
        unsafe {
            let zero = PROPVARIANT::from(0u64);
            let _ = self.player.SetPosition(&MFP_POSITIONTYPE_100NS, &zero);
            let _ = self.player.Play();
        }
    }

    pub fn shutdown(&mut self) {
        unsafe {
            let _ = self.player.Stop();
            let _ = self.player.Shutdown();
            let _ = DestroyWindow(self.host);
        }
        let _ = LPARAM(0);
    }
}
