//! Application state, window procedure and input handling.

use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{channel, Receiver};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use windows::core::PCWSTR;
use windows::Win32::Foundation::{BOOL, HWND, LPARAM, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    GetMonitorInfoW, InvalidateRect, MonitorFromWindow, MONITORINFO, MONITOR_DEFAULTTONEAREST,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    ReleaseCapture, SetCapture, VK_1, VK_DOWN, VK_END, VK_ESCAPE, VK_F5, VK_F11, VK_HOME,
    VK_LEFT, VK_NEXT, VK_PRIOR, VK_RIGHT, VK_SPACE, VK_UP,
};
use windows::Win32::UI::WindowsAndMessaging::*;

use crate::files::{self, Kind};
use crate::image::{self, Decoded};
use crate::render::{Quality, Renderer};
use crate::settings::{self, Settings};
use crate::shell::{open_location as shell_open_location, show_properties as shell_show_properties};
use crate::video::VideoPlayer;
use crate::view::{self, View};
use crate::win;

pub const WM_APP_LOADED: u32 = WM_APP + 1;
const TIMER_ANIM: usize = 1;
const TIMER_VIDEO: usize = 2;

const EDGE: i32 = 6;
/// Height of the invisible title strip at the top of the window, in DIPs.
const TITLE: f64 = 40.0;
/// Dim grey used for the update note in the empty window.
const NOTICE: windows::Win32::Foundation::COLORREF =
    windows::Win32::Foundation::COLORREF(0x00A0_A0A0);

// ---------------------------------------------------------------- loader

struct Job {
    path: String,
    max_w: u32,
    max_h: u32,
}

struct Queue {
    jobs: Mutex<VecDeque<Job>>,
    cv: Condvar,
}

pub struct Loader {
    queue: Arc<Queue>,
    rx: Receiver<(String, Result<Decoded, String>)>,
    hwnd: isize,
}

impl Loader {
    pub fn new(hwnd: HWND) -> Self {
        let queue = Arc::new(Queue {
            jobs: Mutex::new(VecDeque::new()),
            cv: Condvar::new(),
        });
        let (tx, rx) = channel();
        let q = queue.clone();
        let target = hwnd.0 as isize;

        std::thread::spawn(move || loop {
            let job = {
                let mut jobs = q.jobs.lock().unwrap();
                loop {
                    // Newest request wins: pop from the back.
                    if let Some(job) = jobs.pop_back() {
                        break job;
                    }
                    jobs = q.cv.wait(jobs).unwrap();
                }
            };
            let result = image::decode(&job.path, job.max_w, job.max_h);
            let failed = result.is_err();
            if tx.send((job.path.clone(), result)).is_err() {
                return;
            }
            unsafe {
                let _ = PostMessageW(
                    HWND(target as *mut _),
                    WM_APP_LOADED,
                    WPARAM(if failed { 1 } else { 0 }),
                    LPARAM(0),
                );
            }
        });

        Self {
            queue,
            rx,
            hwnd: hwnd.0 as isize,
        }
    }

    pub fn request(&self, path: &str, max_w: u32, max_h: u32) {
        {
            let mut jobs = self.queue.jobs.lock().unwrap();
            // Anything not yet started is obsolete once we navigate elsewhere.
            jobs.retain(|j| j.path != path);
            jobs.push_back(Job {
                path: path.to_string(),
                max_w: max_w.max(1),
                max_h: max_h.max(1),
            });
        }
        self.queue.cv.notify_one();
    }

    fn drain(&self) -> Vec<(String, Result<Decoded, String>)> {
        let mut out = Vec::new();
        while let Ok(item) = self.rx.try_recv() {
            out.push(item);
        }
        let _ = self.hwnd;
        out
    }
}

// ---------------------------------------------------------------- anim

pub struct Animation {
    frame: usize,
    deadline: Instant,
}

// ---------------------------------------------------------------- app

pub struct App {
    pub hwnd: HWND,
    pub renderer: Renderer,
    pub view: View,
    pub dec: Option<Arc<Decoded>>,
    pub want: String,
    pub list: Vec<String>,
    pub idx: usize,
    pub fit: bool,
    pub pixels_mode: bool,
    pub full_requested: bool,
    pub error: Option<String>,
    pub title: String,
    pub loader: Loader,
    pub anim: Option<Animation>,
    pub video: Option<VideoPlayer>,
    pub fullscreen: bool,
    /// Shown in the empty window on the first start after an update.
    pub notice: Option<String>,
    restore: Option<(i32, i32, i32, i32)>,
    dragging: bool,
    drag_start_cursor: (f64, f64),
    drag_start_off: (f64, f64),
    painted: bool,
    pub setup_done: bool,
    pub opted_out: bool,
}

impl App {
    pub fn new(hwnd: HWND, settings: Settings) -> Self {
        let loader = Loader::new(hwnd);
        Self {
            hwnd,
            renderer: Renderer::new().expect("Direct2D factory"),
            view: View::default(),
            dec: None,
            want: String::new(),
            list: Vec::new(),
            idx: 0,
            fit: true,
            pixels_mode: false,
            full_requested: false,
            error: None,
            title: String::from("Obo Photo Viewer"),
            loader,
            anim: None,
            video: None,
            fullscreen: false,
            notice: None,
            restore: None,
            dragging: false,
            drag_start_cursor: (0.0, 0.0),
            drag_start_off: (0.0, 0.0),
            painted: false,
            setup_done: settings.setup_done,
            opted_out: settings.opted_out,
        }
    }

    // ------------------------------------------------------------ loading

    /// Single entry point for showing a file: picks video or image handling.
    fn load(&mut self, path: String) {
        self.want = path.clone();
        self.error = None;
        self.anim = None;
        self.full_requested = false;
        self.stop_video();
        unsafe {
            let _ = KillTimer(self.hwnd, TIMER_ANIM);
        }
        self.set_title(&path);

        if files::kind_of(&path) == Some(Kind::Video) {
            self.dec = None;
            self.renderer.drop_target();
            match VideoPlayer::open(self.hwnd, &path) {
                Ok(v) => {
                    self.video = Some(v);
                    unsafe {
                        SetTimer(self.hwnd, TIMER_VIDEO, 100, None);
                    }
                }
                Err(e) => self.error = Some(e),
            }
            self.invalidate();
            return;
        }

        let (w, h) = unsafe { win::client_px(self.hwnd) };
        self.loader.request(&path, w, h);
    }

    fn stop_video(&mut self) {
        if let Some(mut v) = self.video.take() {
            v.shutdown();
            unsafe {
                let _ = KillTimer(self.hwnd, TIMER_VIDEO);
            }
            // Media Foundation composited into our window; start from a clean target.
            self.renderer.drop_target();
            self.invalidate();
        }
    }

    pub fn resize_video(&mut self) {
        if let Some(v) = &self.video {
            v.resize(self.hwnd);
        }
    }

    pub fn poll_video(&mut self) {
        if let Some(v) = &self.video {
            if v.near_end() {
                v.restart();
            }
        }
    }

    pub fn open(&mut self, path: &str) {
        let path = absolutize(path);
        let dir = Path::new(&path)
            .parent()
            .map(|p| p.to_path_buf())
            .unwrap_or_else(|| PathBuf::from("."));

        if self.list.is_empty() || !self.list.iter().any(|p| p == &path) {
            self.list = files::scan(&dir);
        }
        self.idx = self
            .list
            .iter()
            .position(|p| p == &path)
            .unwrap_or_else(|| {
                self.list.insert(0, path.clone());
                0
            });

        self.load(path);
    }

    pub fn next(&mut self) {
        if self.list.is_empty() {
            return;
        }
        self.idx = (self.idx + 1) % self.list.len();
        let p = self.list[self.idx].clone();
        self.load(p);
    }

    pub fn prev(&mut self) {
        if self.list.is_empty() {
            return;
        }
        self.idx = if self.idx == 0 {
            self.list.len() - 1
        } else {
            self.idx - 1
        };
        let p = self.list[self.idx].clone();
        self.load(p);
    }

    pub fn rescan(&mut self) {
        let path = self.want.clone();
        if path.is_empty() {
            return;
        }
        let dir = Path::new(&path).parent().unwrap_or(Path::new("."));
        self.list = files::scan(dir);
        if let Some(i) = self.list.iter().position(|p| p == &path) {
            self.idx = i;
        } else if !self.list.is_empty() {
            self.idx = self.idx.min(self.list.len() - 1);
        }
    }

    fn set_title(&mut self, path: &str) {
        let name = Path::new(path)
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("")
            .to_string();
        self.title = if name.is_empty() {
            "Obo Photo Viewer".to_string()
        } else {
            format!("{name} - Obo Photo Viewer")
        };
        let wtitle = win::wide(&self.title);
        unsafe {
            let _ = SetWindowTextW(self.hwnd, PCWSTR(wtitle.as_ptr()));
        }
    }

    pub fn poll_loaded(&mut self) {
        let items = self.loader.drain();
        if items.is_empty() {
            return;
        }
        let mut best: Option<(String, Result<Decoded, String>)> = None;
        for item in items {
            if item.0 == self.want {
                best = Some(item);
            }
        }
        let Some((path, result)) = best else {
            return;
        };
        if path != self.want {
            return;
        }
        match result {
            Ok(dec) => self.install(dec),
            Err(e) => {
                self.error = Some(e);
                self.dec = None;
                self.renderer.drop_target();
                self.invalidate();
            }
        }
    }

    fn install(&mut self, dec: Decoded) {
        let dec = Arc::new(dec);
        self.dec = Some(dec.clone());
        self.error = None;
        self.anim = None;

        let rot = image::orientation_degrees(dec.orientation);
        self.ensure_target();
        self.upload_frame(0);

        let (vw, vh) = unsafe { win::client_dips(self.hwnd) };
        let dpi = unsafe { win::dpi_scale(self.hwnd) };
        if self.fit {
            self.view.fit(dec.w, dec.h, rot, vw, vh, dpi);
        } else {
            self.view.clamp(dec.w, dec.h, rot, vw, vh);
        }

        if dec.is_animated() {
            let delay = dec.frames[0].delay_ms.max(20);
            self.anim = Some(Animation {
                frame: 0,
                deadline: Instant::now() + Duration::from_millis(delay as u64),
            });
            unsafe {
                SetTimer(self.hwnd, TIMER_ANIM, delay, None);
            }
        } else {
            unsafe {
                let _ = KillTimer(self.hwnd, TIMER_ANIM);
            }
        }

        self.invalidate();
    }

    fn upload_frame(&mut self, index: usize) {
        let Some(dec) = &self.dec else {
            return;
        };
        let Some(frame) = dec.frames.get(index) else {
            return;
        };
        let (w, h) = (dec.w, dec.h);
        if let Err(e) = self.renderer.upload(w, h, &frame.pixels) {
            eprintln!("upload failed: {e}");
            self.renderer.drop_target();
        }
    }

    pub fn tick_anim(&mut self) {        let Some(dec) = self.dec.clone() else {
            return;
        };
        if !dec.is_animated() {
            return;
        }
        let now = Instant::now();
        let Some(anim) = &mut self.anim else {
            return;
        };
        if now < anim.deadline {
            return;
        }
        let n = dec.frames.len();
        anim.frame = (anim.frame + 1) % n;
        let delay = dec.frames[anim.frame].delay_ms.max(20);
        anim.deadline = now + Duration::from_millis(delay as u64);
        let frame = anim.frame;
        self.upload_frame(frame);
        unsafe {
            SetTimer(self.hwnd, TIMER_ANIM, delay, None);
        }
        self.invalidate();
    }

    // ------------------------------------------------------------ view

    fn ensure_target(&mut self) {
        let (w, h) = unsafe { win::client_px(self.hwnd) };
        if let Err(e) = self.renderer.ensure(self.hwnd, w, h) {
            eprintln!("render target failed: {e} (px {w}x{h})");
        }
    }

    pub fn invalidate(&self) {
        unsafe {
            let _ = InvalidateRect(self.hwnd, None, BOOL(0));
        }
    }

    pub fn paint(&mut self) {
        if self.video.is_some() {
            // The mfplay child window covers the client area; nothing to draw.
            return;
        }
        if let Some(err) = &self.error {
            let name = Path::new(&self.want)
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("file");
            draw_message(self.hwnd, &format!("Cannot open {name}\n\n{err}"));
            self.painted = true;
            return;
        }
        self.ensure_target();        let (w, h) = unsafe { win::client_px(self.hwnd) };
        self.renderer.ensure(self.hwnd, w, h).ok();

        if self.dec.is_some() && !self.renderer.has_bitmap() {
            let f = self.anim.as_ref().map(|a| a.frame).unwrap_or(0);
            self.upload_frame(f);
        }

        let (vw, vh) = unsafe { win::client_dips(self.hwnd) };
        let dpi = unsafe { win::dpi_scale(self.hwnd) };
        let rot = self
            .dec
            .as_ref()
            .map(|d| image::orientation_degrees(d.orientation))
            .unwrap_or(0);

        if let Some(dec) = &self.dec {
            self.view.clamp(dec.w, dec.h, rot, vw, vh);
        }

        let quality = if self.pixels_mode || self.view.scale * dpi >= 2.0 {
            Quality::Pixels
        } else {
            Quality::Smooth
        };

        let res = self
            .renderer
            .draw(vw, vh, self.view.scale, self.view.ox, self.view.oy, rot, quality);
        if let Err(e) = res {
            eprintln!("draw failed: {e} (client {vw}x{vh} dips)");
            // Device lost: rebuild on the next paint.
            self.renderer.drop_target();
            self.invalidate();
        }
        if self.dec.is_none() && self.want.is_empty() {
            if let Some(note) = &self.notice {
                draw_text(self.hwnd, note, NOTICE);
            }
        }
        self.painted = true;
    }

    pub fn reset_view(&mut self) {
        self.fit = true;
        self.refit();
        self.invalidate();
    }

    pub fn actual_size(&mut self) {
        let Some(dec) = &self.dec else {
            return;
        };
        let dpi = unsafe { win::dpi_scale(self.hwnd) };
        self.view.scale = view::one_to_one(dpi);
        self.view.ox = 0.0;
        self.view.oy = 0.0;
        self.fit = false;
        let (vw, vh) = unsafe { win::client_dips(self.hwnd) };
        let rot = image::orientation_degrees(dec.orientation);
        self.view.clamp(dec.w, dec.h, rot, vw, vh);
        self.maybe_upgrade_resolution();
        self.invalidate();
    }

    pub fn refit(&mut self) {
        let Some(dec) = self.dec.clone() else {
            return;
        };
        let (vw, vh) = unsafe { win::client_dips(self.hwnd) };
        let dpi = unsafe { win::dpi_scale(self.hwnd) };
        let rot = image::orientation_degrees(dec.orientation);
        if self.fit {
            self.view.fit(dec.w, dec.h, rot, vw, vh, dpi);
        } else {
            self.view.clamp(dec.w, dec.h, rot, vw, vh);
        }
        self.maybe_refetch_for_viewport();
    }

    /// After a resize the preview may be smaller than the new viewport: decode
    /// again at the size we actually need (never beyond the source resolution).
    fn maybe_refetch_for_viewport(&mut self) {
        let Some(dec) = &self.dec else {
            return;
        };
        if dec.is_animated() {
            return;
        }
        let (cw, ch) = unsafe { win::client_px(self.hwnd) };
        let need_w = cw.min(dec.nat_w);
        let need_h = ch.min(dec.nat_h);
        if dec.w + 48 < need_w || dec.h + 48 < need_h {
            self.full_requested = false;
            let path = self.want.clone();
            self.loader.request(&path, need_w, need_h);
        }
    }

    fn can_pan(&self) -> bool {
        let Some(dec) = &self.dec else {
            return false;
        };
        let (vw, vh) = unsafe { win::client_dips(self.hwnd) };
        let rot = image::orientation_degrees(dec.orientation);
        self.view.is_zoomed(dec.w, dec.h, rot, vw, vh)
    }

    // ------------------------------------------------------------ input

    pub fn wheel(&mut self, delta: i32) {
        let Some(dec) = self.dec.clone() else {
            return;
        };
        let (vw, vh) = unsafe { win::client_dips(self.hwnd) };
        let cursor = unsafe { win::cursor_dips(self.hwnd) };
        let rot = image::orientation_degrees(dec.orientation);
        let steps = delta as f64 / 120.0;
        let factor = 1.25f64.powf(steps);
        self.view
            .zoom_at(factor, cursor, vw, vh, dec.w, dec.h, rot);
        self.fit = false;
        self.maybe_upgrade_resolution();
        self.invalidate();
    }

    /// Re-decode at native resolution once the view passes 1:1, so deep zooms
    /// show real pixels instead of upscaled preview pixels.
    fn maybe_upgrade_resolution(&mut self) {
        let Some(dec) = &self.dec else {
            return;
        };
        if self.full_requested || (dec.w >= dec.nat_w && dec.h >= dec.nat_h) {
            return;
        }
        let dpi = unsafe { win::dpi_scale(self.hwnd) };
        if self.view.scale * dpi < 0.95 {
            return;
        }
        self.full_requested = true;
        let (w, h) = (dec.nat_w, dec.nat_h);
        let path = self.want.clone();
        self.loader.request(&path, w, h);
    }

    pub fn mouse_down(&mut self, button: MouseButton) {
        match button {
            MouseButton::Left => {
                if self.can_pan() {
                    self.dragging = true;
                    self.drag_start_cursor = unsafe { win::cursor_dips(self.hwnd) };
                    self.drag_start_off = (self.view.ox, self.view.oy);
                    unsafe {
                        SetCapture(self.hwnd);
                    }
                } else {
                    // Nothing to pan: let the OS move the window.
                    unsafe {
                        let _ = ReleaseCapture();
                        let _ = SendMessageW(
                            self.hwnd,
                            WM_NCLBUTTONDOWN,
                            WPARAM(HTCAPTION as usize),
                            LPARAM(0),
                        );
                    }
                }
            }
            MouseButton::X1 => self.prev(),
            MouseButton::X2 => self.next(),
        }
    }

    pub fn mouse_up(&mut self) {
        if self.dragging {
            self.dragging = false;
            unsafe {
                let _ = ReleaseCapture();
            }
        }
    }

    pub fn mouse_move(&mut self) {
        if !self.dragging {
            return;
        }
        let Some(dec) = self.dec.clone() else {
            return;
        };
        let (vw, vh) = unsafe { win::client_dips(self.hwnd) };
        let cur = unsafe { win::cursor_dips(self.hwnd) };
        self.view.ox = self.drag_start_off.0 + (cur.0 - self.drag_start_cursor.0);
        self.view.oy = self.drag_start_off.1 + (cur.1 - self.drag_start_cursor.1);
        let rot = image::orientation_degrees(dec.orientation);
        self.view.clamp(dec.w, dec.h, rot, vw, vh);
        self.invalidate();
    }

    pub fn key_down(&mut self, vk: u16) {
        match vk {
            v if v == VK_LEFT.0 || v == VK_UP.0 || v == VK_PRIOR.0 => self.prev(),
            v if v == VK_RIGHT.0 || v == VK_DOWN.0 || v == VK_NEXT.0 => self.next(),
            v if v == VK_SPACE.0 || v == VK_HOME.0 || v == VK_END.0 => self.reset_view(),
            v if v == VK_1.0 => self.actual_size(),
            v if v == VK_ESCAPE.0 => {
                if self.fullscreen {
                    self.toggle_fullscreen();
                } else {
                    unsafe {
                        let _ = DestroyWindow(self.hwnd);
                    }
                }
            }
            v if v == VK_F11.0 || v == b'F' as u16 => self.toggle_fullscreen(),
            v if v == b'N' as u16 => {
                self.pixels_mode = !self.pixels_mode;
                self.invalidate();
            }
            v if v == VK_F5.0 => self.rescan(),
            _ => {}
        }
    }

    pub fn toggle_fullscreen(&mut self) {
        unsafe {
            if !self.fullscreen {
                let style = GetWindowLongPtrW(self.hwnd, GWL_STYLE);
                let rc = win::window_rect(self.hwnd);
                self.restore = Some((
                    rc.left,
                    rc.top,
                    rc.right - rc.left,
                    rc.bottom - rc.top,
                ));
                let _ = style;
                SetWindowLongPtrW(
                    self.hwnd,
                    GWL_STYLE,
                    (WS_POPUP.0 | WS_VISIBLE.0) as isize,
                );
                let mon = MonitorFromWindow(self.hwnd, MONITOR_DEFAULTTONEAREST);
                let mut mi = MONITORINFO {
                    cbSize: std::mem::size_of::<MONITORINFO>() as u32,
                    ..Default::default()
                };
                if GetMonitorInfoW(mon, &mut mi).as_bool() {
                    let r = mi.rcMonitor;
                    let _ = SetWindowPos(
                        self.hwnd,
                        None,
                        r.left,
                        r.top,
                        r.right - r.left,
                        r.bottom - r.top,
                        SWP_FRAMECHANGED | SWP_NOZORDER,
                    );
                }
                self.fullscreen = true;
            } else {
                if let Some((x, y, w, h)) = self.restore.take() {
                    SetWindowLongPtrW(
                        self.hwnd,
                        GWL_STYLE,
                        // Keep the minimize/maximize/sysmenu bits: drag-to-edge
                        // snapping needs them, and losing them here would leave
                        // the window unsnappable after fullscreen.
                        (WS_POPUP.0
                            | WS_THICKFRAME.0
                            | WS_MINIMIZEBOX.0
                            | WS_MAXIMIZEBOX.0
                            | WS_SYSMENU.0
                            | WS_VISIBLE.0) as isize,
                    );
                    let _ = SetWindowPos(
                        self.hwnd,
                        None,
                        x,
                        y,
                        w,
                        h,
                        SWP_FRAMECHANGED | SWP_NOZORDER,
                    );
                }
                self.fullscreen = false;
            }
            self.renderer.drop_target();
            self.refit();
            self.invalidate();
        }
    }

    pub fn hit_test(&self, x: i32, y: i32) -> isize {
        if self.fullscreen {
            return HTCLIENT as isize;
        }
        let mut rc = RECT::default();
        unsafe {
            let _ = GetClientRect(self.hwnd, &mut rc);
        }
        let (w, h) = (rc.right, rc.bottom);
        let left = x < EDGE;
        let right = x >= w - EDGE;
        let top = y < EDGE;
        let bottom = y >= h - EDGE;

        // The top strip is a title bar: dragging it always moves the window,
        // even when a zoomed image would otherwise pan. Left and right edges
        // keep their resize handles all the way up.
        let title = (TITLE * unsafe { win::dpi_scale(self.hwnd) }).round() as i32;
        if y < title && !left && !right {
            return HTCAPTION as isize;
        }

        let ht = if left && top {
            HTTOPLEFT
        } else if right && top {
            HTTOPRIGHT
        } else if left && bottom {
            HTBOTTOMLEFT
        } else if right && bottom {
            HTBOTTOMRIGHT
        } else if left {
            HTLEFT
        } else if right {
            HTRIGHT
        } else if bottom {
            HTBOTTOM
        } else {
            return HTCLIENT as isize;
        };
        ht as isize
    }

    // ------------------------------------------------------------ misc

    pub fn on_close(&mut self) {
        unsafe {
            let maximized = IsZoomed(self.hwnd).as_bool();
            let rc = if maximized {
                if let Some((x, y, w, h)) = self.restore {
                    RECT {
                        left: x,
                        top: y,
                        right: x + w,
                        bottom: y + h,
                    }
                } else {
                    win::window_rect(self.hwnd)
                }
            } else {
                win::window_rect(self.hwnd)
            };
            // Start from what is on disk so fields this window does not own
            // (the version seen last) survive the write.
            let mut cfg = settings::load();
            cfg.x = rc.left;
            cfg.y = rc.top;
            cfg.w = rc.right - rc.left;
            cfg.h = rc.bottom - rc.top;
            cfg.maximized = maximized;
            cfg.setup_done = self.setup_done;
            cfg.opted_out = self.opted_out;
            settings::save(cfg);
        }
    }

    /// Silent install of the copy and the "Open with" registration. Runs before
    /// the message loop, so closing the window immediately still installs it.
    /// Skipped when the user removed it with `--uninstall` (marker `p=2`) and
    /// from a USB stick or share, where it stays a portable viewer.
    pub fn finish_setup(&mut self) {
        if self.opted_out || self.setup_done && crate::shell::registration_intact() {
            return;
        }
        if crate::shell::running_portable() {
            return;
        }
        if crate::shell::install_associations().is_ok() {
            // Persisted by the normal save on close, like the window geometry.
            self.setup_done = true;
        }
    }

    pub fn handle_drop(&mut self, path: &str) {
        if files::kind_of(path).is_some() {
            self.list.clear();
            self.open(path);
        }
    }

    pub fn copy_current(&self) {
        if let Some(dec) = &self.dec {
            let idx = self.anim.as_ref().map(|a| a.frame).unwrap_or(0);
            if let Some(f) = dec.frames.get(idx) {
                crate::shell::copy_image(dec.w, dec.h, &f.pixels);
            }
        }
    }

    pub fn run_command(&mut self, cmd: usize) {
        use crate::shell::*;
        match cmd {
            CMD_FIT => self.reset_view(),
            CMD_ACTUAL => self.actual_size(),
            CMD_PREV => self.prev(),
            CMD_NEXT => self.next(),
            CMD_COPY => self.copy_current(),
            CMD_LOCATION => {
                if !self.want.is_empty() {
                    shell_open_location(self.hwnd, &self.want);
                }
            }
            CMD_PROPERTIES => {
                if !self.want.is_empty() {
                    shell_show_properties(self.hwnd, &self.want);
                }
            }
            CMD_FULLSCREEN => self.toggle_fullscreen(),
            CMD_DEFAULT => {
                crate::shell::set_as_default();
            }
            CMD_EXIT => unsafe {
                let _ = DestroyWindow(self.hwnd);
            },
            _ => {}
        }
    }
}

#[derive(Clone, Copy)]
pub enum MouseButton {
    Left,
    X1,
    X2,
}

/// Paint a centred text message with GDI (used for load errors).
fn draw_message(hwnd: HWND, text: &str) {
    use windows::Win32::Foundation::COLORREF;
    use windows::Win32::Graphics::Gdi::{CreateSolidBrush, DeleteObject, FillRect, GetDC, ReleaseDC};

    unsafe {
        let hdc = GetDC(hwnd);
        if hdc.0.is_null() {
            return;
        }
        let mut rc = RECT::default();
        let _ = GetClientRect(hwnd, &mut rc);

        let bg = CreateSolidBrush(COLORREF(0x0014_1414));
        FillRect(hdc, &rc, bg);
        let _ = DeleteObject(bg);
        ReleaseDC(hwnd, hdc);
    }
    draw_text(hwnd, text, COLORREF(0x00C8_C8C8));
}

/// Paint centred text over whatever is already in the client area.
fn draw_text(hwnd: HWND, text: &str, color: windows::Win32::Foundation::COLORREF) {
    use windows::Win32::Graphics::Gdi::{
        DrawTextW, GetDC, ReleaseDC, SetBkMode, SetTextColor, DT_CENTER, DT_WORDBREAK, TRANSPARENT,
    };

    unsafe {
        let hdc = GetDC(hwnd);
        if hdc.0.is_null() {
            return;
        }
        let mut rc = RECT::default();
        let _ = GetClientRect(hwnd, &mut rc);

        let mut text_rc = RECT {
            left: rc.left + 24,
            top: rc.top + 24,
            right: rc.right - 24,
            bottom: rc.bottom - 24,
        };
        SetBkMode(hdc, TRANSPARENT);
        SetTextColor(hdc, color);
        let mut buf = crate::win::wide(text);
        let len = buf.len().saturating_sub(1);
        let format = DT_CENTER | DT_WORDBREAK;

        // Measure first: DT_VCENTER does nothing for wrapped text.
        let mut measure = text_rc;
        DrawTextW(
            hdc,
            &mut buf[..len],
            &mut measure,
            format | windows::Win32::Graphics::Gdi::DT_CALCRECT,
        );
        let height = measure.bottom - measure.top;
        let centre = (text_rc.top + text_rc.bottom) / 2;
        text_rc.top = centre - height / 2;
        text_rc.bottom = text_rc.top + height;

        DrawTextW(hdc, &mut buf[..len], &mut text_rc, format);
        ReleaseDC(hwnd, hdc);
    }
}

fn absolutize(path: &str) -> String {
    let p = Path::new(path);
    if p.is_absolute() {
        path.to_string()
    } else {
        std::env::current_dir()
            .map(|d| d.join(p).to_string_lossy().to_string())
            .unwrap_or_else(|_| path.to_string())
    }
}
