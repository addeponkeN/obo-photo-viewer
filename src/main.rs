#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod app;
mod files;
mod icon;
mod image;
mod render;
mod settings;
mod shell;
mod view;
mod video;
mod win;

use std::time::Instant;

use windows::core::PCWSTR;
use windows::Win32::Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, EndPaint, GetMonitorInfoW, MonitorFromWindow, MONITORINFO, MONITOR_DEFAULTTONEAREST,
    PAINTSTRUCT, ScreenToClient,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::HiDpi::{
    SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
};
use windows::Win32::UI::Input::KeyboardAndMouse::VK_ESCAPE;
use windows::Win32::UI::Shell::DragAcceptFiles;
use windows::Win32::UI::WindowsAndMessaging::*;

use app::{App, MouseButton, WM_APP_LOADED};

static mut START_TIME: Option<Instant> = None;
static mut FIRST_PAINT_LOGGED: bool = false;
static mut BENCHMARK: bool = false;

fn app_ptr(hwnd: HWND) -> *mut App {
    unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut App }
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    // WS_POPUP | WS_THICKFRAME would otherwise reserve a non-client frame that
    // Windows fills with a ~7 px opaque strip along the top of the window. Give
    // the whole window to the client area and let the hit-test keep the edges
    // resizable. Answered before the app pointer exists: window creation asks
    // for it too.
    if msg == WM_NCCALCSIZE {
        return LRESULT(0);
    }

    // Same frame, painted instead of sized: activation changes and non-client
    // paint still run DefWindowProc's themed border routine, which draws a
    // light strip along the top and left and a dark one along the bottom and
    // right, straight over the image. It only shows once the window is
    // repainted, so it appears when the window loses focus and goes away on
    // the next client paint. There is no frame, so decline both.
    if msg == WM_NCPAINT {
        return LRESULT(0);
    }
    if msg == WM_NCACTIVATE {
        return LRESULT(1);
    }

    let ptr = app_ptr(hwnd);

    if ptr.is_null() {
        return DefWindowProcW(hwnd, msg, wp, lp);
    }

    match msg {
        WM_SIZE => {
            let app = &mut *ptr;
            let (w, h) = win::client_px(hwnd);
            let _ = app.renderer.ensure(hwnd, w, h);
            app.refit();
            app.resize_video();
            LRESULT(0)
        }
        WM_PAINT => {
            let mut ps = PAINTSTRUCT::default();
            let _ = BeginPaint(hwnd, &mut ps);
            let app = &mut *ptr;
            app.paint();
            let _ = EndPaint(hwnd, &ps);
            log_first_paint();
            LRESULT(0)
        }
        WM_ERASEBKGND => LRESULT(1),
        WM_APP_LOADED => {
            let app = &mut *ptr;
            app.poll_loaded();
            LRESULT(0)
        }
        WM_TIMER => {
            let app = &mut *ptr;
            if wp.0 == 1 {
                app.tick_anim();
            } else if wp.0 == 2 {
                app.poll_video();
            }
            LRESULT(0)
        }
        WM_MOUSEWHEEL => {
            let delta = ((wp.0 >> 16) as i16) as i32;
            let app = &mut *ptr;
            app.wheel(delta);
            LRESULT(0)
        }
        WM_LBUTTONDOWN => {
            let app = &mut *ptr;
            app.mouse_down(MouseButton::Left);
            LRESULT(0)
        }
        WM_LBUTTONDBLCLK => {
            let app = &mut *ptr;
            app.toggle_fullscreen();
            LRESULT(0)
        }
        WM_NCLBUTTONDBLCLK => {
            // The first click on an image that cannot pan turns into a caption
            // drag (see App::mouse_down), so the second arrives as a
            // non-client double-click and would maximize the window. Toggle
            // fullscreen instead, same as a double-click on the image.
            if (wp.0 & 0xffff) as isize == HTCAPTION as isize {
                let app = &mut *ptr;
                app.toggle_fullscreen();
                LRESULT(0)
            } else {
                DefWindowProcW(hwnd, msg, wp, lp)
            }
        }
        WM_LBUTTONUP | WM_MBUTTONUP | WM_XBUTTONUP | WM_CAPTURECHANGED => {
            let xbutton = ((wp.0 >> 16) & 0xffff) as u16;
            if msg == WM_MBUTTONUP {
                let _ = DestroyWindow(hwnd);
                return LRESULT(0);
            }
            let app = &mut *ptr;
            if msg == WM_XBUTTONUP {
                match xbutton {
                    1 => app.mouse_down(MouseButton::X1),
                    2 => app.mouse_down(MouseButton::X2),
                    _ => {}
                }
            } else {
                app.mouse_up();
            }
            LRESULT(0)
        }
        WM_MOUSEMOVE => {
            let app = &mut *ptr;
            app.mouse_move();
            LRESULT(0)
        }
        WM_CONTEXTMENU => {
            let has_file = {
                let app = &*ptr;
                !app.want.is_empty()
            };
            let cmd = shell::popup_menu(hwnd, has_file);
            if cmd != 0 {
                let app = &mut *ptr;
                app.run_command(cmd);
            }
            LRESULT(0)
        }
        WM_NCRBUTTONUP => {
            // WS_SYSMENU is needed for snapping, and it makes the title strip
            // answer right-clicks with the system menu. Keep the app's own
            // context menu there, matching the right-click-anywhere behaviour.
            let x = (lp.0 & 0xffff) as i16 as i32;
            let y = ((lp.0 >> 16) & 0xffff) as i16 as i32;
            let mut pt = POINT { x, y };
            let _ = ScreenToClient(hwnd, &mut pt);
            let app = &mut *ptr;
            if app.hit_test(pt.x, pt.y) != HTCAPTION as isize {
                return DefWindowProcW(hwnd, msg, wp, lp);
            }
            let cmd = shell::popup_menu(hwnd, !app.want.is_empty());
            if cmd != 0 {
                app.run_command(cmd);
            }
            LRESULT(0)
        }
        WM_COMMAND => {
            let id = (wp.0 & 0xffff) as usize;
            let app = &mut *ptr;
            app.run_command(id);
            LRESULT(0)
        }
        WM_KEYDOWN => {
            let app = &mut *ptr;
            app.key_down(wp.0 as u16);
            LRESULT(0)
        }
        WM_SYSKEYDOWN => {
            if wp.0 as u16 == VK_ESCAPE.0 {
                let app = &mut *ptr;
                app.key_down(wp.0 as u16);
            }
            DefWindowProcW(hwnd, msg, wp, lp)
        }
        WM_NCHITTEST => {
            let x = (lp.0 & 0xffff) as i16 as i32;
            let y = ((lp.0 >> 16) & 0xffff) as i16 as i32;
            let mut pt = POINT { x, y };
            let _ = ScreenToClient(hwnd, &mut pt);
            let app = &mut *ptr;
            LRESULT(app.hit_test(pt.x, pt.y))
        }
        WM_DROPFILES => {
            let hdrop = windows::Win32::UI::Shell::HDROP(lp.0 as *mut _);
            let mut buf = [0u16; 1024];
            let n = windows::Win32::UI::Shell::DragQueryFileW(hdrop, 0, Some(&mut buf));
            if n > 0 {
                let path = String::from_utf16_lossy(&buf[..n as usize]);
                let app = &mut *ptr;
                app.handle_drop(&path);
            }
            windows::Win32::UI::Shell::DragFinish(hdrop);
            LRESULT(0)
        }
        WM_CLOSE => {
            let app = &mut *ptr;
            app.on_close();
            let _ = DestroyWindow(hwnd);
            LRESULT(0)
        }
        WM_DESTROY => {
            PostQuitMessage(0);
            LRESULT(0)
        }
        WM_DPICHANGED => {
            let app = &mut *ptr;
            app.renderer.drop_target();
            app.refit();
            app.invalidate();
            LRESULT(0)
        }
        WM_GETMINMAXINFO => {
            let mmi = lp.0 as *mut MINMAXINFO;
            if !mmi.is_null() {
                (*mmi).ptMinTrackSize.x = 240;
                (*mmi).ptMinTrackSize.y = 160;
                // A maximized popup would cover the whole monitor; keep the
                // client (now the whole window) inside the work area.
                let mon = MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST);
                let mut mi = MONITORINFO {
                    cbSize: std::mem::size_of::<MONITORINFO>() as u32,
                    ..Default::default()
                };
                if GetMonitorInfoW(mon, &mut mi).as_bool() {
                    let (work, screen) = (mi.rcWork, mi.rcMonitor);
                    (*mmi).ptMaxPosition.x = work.left - screen.left;
                    (*mmi).ptMaxPosition.y = work.top - screen.top;
                    (*mmi).ptMaxSize.x = work.right - work.left;
                    (*mmi).ptMaxSize.y = work.bottom - work.top;
                }
            }
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wp, lp),
    }
}

fn bench_log_path() -> Option<std::path::PathBuf> {
    let temp = std::env::var_os("TEMP")?;
    Some(std::path::PathBuf::from(temp).join("obo-bench.log"))
}

fn log_first_paint() {
    unsafe {
        if FIRST_PAINT_LOGGED {
            return;
        }
        FIRST_PAINT_LOGGED = true;
        let Some(start) = START_TIME else {
            return;
        };
        let ms = start.elapsed().as_secs_f64() * 1000.0;
        if BENCHMARK {
            eprintln!("first paint at {ms:.1} ms");
            if let Some(path) = bench_log_path() {
                let _ = std::fs::write(path, format!("first_paint_ms={ms:.1}\n"));
            }
        }
    }
}

fn clamp_to_screen(rc: RECT) -> RECT {
    unsafe {
        let vx = GetSystemMetrics(SM_XVIRTUALSCREEN);
        let vy = GetSystemMetrics(SM_YVIRTUALSCREEN);
        let vw = GetSystemMetrics(SM_CXVIRTUALSCREEN);
        let vh = GetSystemMetrics(SM_CYVIRTUALSCREEN);
        let w = (rc.right - rc.left).clamp(240, vw);
        let h = (rc.bottom - rc.top).clamp(160, vh);
        let mut x = rc.left;
        let mut y = rc.top;
        if x + w < vx || x > vx + vw - 80 {
            x = vx + (vw - w) / 2;
        }
        if y + 40 > vy + vh || y < vy {
            y = vy + (vh - h) / 2;
        }
        RECT {
            left: x,
            top: y,
            right: x + w,
            bottom: y + h,
        }
    }
}

/// Remember the running version and, on the first start of a different build,
/// return the note to show in the empty window. An empty record (fresh profile,
/// or a build from before versions were tracked) counts as an update too, so
/// the very first start of this build still announces it.
fn take_update_notice(cfg: &mut settings::Settings) -> Option<String> {
    let current = shell::running_version();
    if cfg.seen_version == current {
        return None;
    }
    cfg.seen_version = current.to_string();
    settings::save(cfg.clone());
    Some(format!("Updated to {current}"))
}

fn run(file: Option<String>) -> windows::core::Result<()> {
    unsafe {
        START_TIME = Some(Instant::now());
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        // mfplay (video) needs COM on the UI thread.
        let _ = windows::Win32::System::Com::CoInitializeEx(
            None,
            windows::Win32::System::Com::COINIT_APARTMENTTHREADED,
        );

        let instance: HINSTANCE = GetModuleHandleW(None)?.into();
        let cursor = LoadCursorW(None, IDC_ARROW)?;

        let big_icon = icon::load(GetSystemMetrics(SM_CXICON));
        let small_icon = icon::load(GetSystemMetrics(SM_CXSMICON));

        let class = WNDCLASSW {
            style: CS_HREDRAW | CS_VREDRAW | CS_DBLCLKS,
            lpfnWndProc: Some(wndproc),
            hInstance: instance,
            lpszClassName: win::APP_CLASS,
            hCursor: cursor,
            hIcon: big_icon.unwrap_or_default(),
            hbrBackground: windows::Win32::Graphics::Gdi::HBRUSH(std::ptr::null_mut()),
            ..Default::default()
        };
        RegisterClassW(&class);

        let mut cfg = settings::load();
        let notice = take_update_notice(&mut cfg);
        let rc = clamp_to_screen(RECT {
            left: cfg.x,
            top: cfg.y,
            right: cfg.x + cfg.w,
            bottom: cfg.y + cfg.h,
        });

        let hwnd = CreateWindowExW(
            WINDOW_EX_STYLE(0),
            win::APP_CLASS,
            win::APP_TITLE,
            // Drag-to-edge snapping needs WS_THICKFRAME, WS_MAXIMIZEBOX and
            // WS_SYSMENU; drop any of them and Windows moves the window but
            // never offers a snap zone. The frame they normally draw is
            // removed by WM_NCCALCSIZE above.
            WS_POPUP | WS_THICKFRAME | WS_MINIMIZEBOX | WS_MAXIMIZEBOX | WS_SYSMENU | WS_VISIBLE,
            rc.left,
            rc.top,
            rc.right - rc.left,
            rc.bottom - rc.top,
            HWND::default(),
            HMENU::default(),
            instance,
            None,
        )?;

        icon::apply(hwnd, big_icon, small_icon);

        if cfg.maximized {
            let _ = ShowWindow(hwnd, SW_MAXIMIZE);
        }

        let mut app = Box::new(App::new(hwnd, cfg));
        app.notice = notice;
        let ptr = &mut *app as *mut App;
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, ptr as isize);

        DragAcceptFiles(hwnd, true);

        if let Some(f) = file {
            app.open(&f);
        }
        app.invalidate();

        // Re-point a stale registration at the installed copy, then create the
        // install on a fresh profile. Done here rather than on a timer so a
        // quick close cannot skip it; the first run pays for a ~400 KB copy,
        // every later run is a registry read.
        if !BENCHMARK {
            shell::ensure_registered();
            app.finish_setup();
        }

        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
        std::mem::forget(app);
    }
    Ok(())
}

fn report(title: &str, text: &str) {
    let t = win::wide(title);
    let m = win::wide(text);
    unsafe {
        MessageBoxW(
            HWND::default(),
            PCWSTR(m.as_ptr()),
            PCWSTR(t.as_ptr()),
            MB_OK | MB_ICONINFORMATION,
        );
    }
}

/// Remember an explicit `--install` / `--defaults` / `--uninstall` in
/// `cache.opvs`, so the next launch agrees with what the user just did.
fn mark_setup(installed: bool) {
    let mut cfg = settings::load();
    if installed {
        cfg.setup_done = true;
        cfg.opted_out = false;
    } else {
        cfg.opted_out = true;
    }
    settings::save(cfg);
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();

    if args.iter().any(|a| a == "--install") {
        match shell::install_associations() {
            Ok(install) => {
                let text = if install.kept_newer {
                    format!(
                        "Registered in \"Open with\" for images and videos (per-user, no admin \
                         needed).\n\nA newer copy was already installed and was kept:\n{}",
                        install.path.display()
                    )
                } else {
                    format!(
                        "Registered in \"Open with\" for images and videos (per-user, no admin \
                         needed).\n\nInstalled copy:\n{}",
                        install.path.display()
                    )
                };
                report("Obo Photo Viewer", &text);
                mark_setup(true);
            }
            Err(e) => report("Obo Photo Viewer", &format!("Registration failed: {e}")),
        }
        return;
    }
    if args.iter().any(|a| a == "--uninstall") {
        let removed = shell::uninstall_associations();
        // Never silently reinstall what was just removed.
        mark_setup(false);
        match removed {
            Ok(()) => report("Obo Photo Viewer", "Registration removed."),
            Err(e) => report("Obo Photo Viewer", &format!("Uninstall failed: {e}")),
        }
        return;
    }
    if args.iter().any(|a| a == "--defaults") {
        let advanced = shell::set_as_default();
        mark_setup(true);
        report(
            "Obo Photo Viewer",
            if advanced {
                "Obo Photo Viewer is registered. Windows will ask you to confirm the defaults."
            } else {
                "Obo Photo Viewer is registered. Windows' Default apps page is opening \u{2014} \
                 set .jpg, .gif and .webm to Obo Photo Viewer there."
            },
        );
        return;
    }

    unsafe {
        BENCHMARK = args.iter().any(|a| a == "--benchmark");
    }
    let file = args.iter().find(|a| !a.starts_with("--")).cloned();

    if let Err(e) = run(file) {
        eprintln!("error: {e}");
        std::process::exit(1);
    }
}
