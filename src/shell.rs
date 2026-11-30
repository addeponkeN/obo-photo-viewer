//! Shell integration: context menu, clipboard, properties, file associations.

use std::path::PathBuf;

use windows::core::{GUID, HSTRING, PCWSTR};
use windows::Win32::Foundation::{HANDLE, HWND, LPARAM, WPARAM, WIN32_ERROR};
use windows::Win32::Storage::FileSystem::{
    GetDriveTypeW, GetFileVersionInfoSizeW, GetFileVersionInfoW, MoveFileExW, VerQueryValueW,
    MOVEFILE_DELAY_UNTIL_REBOOT, VS_FIXEDFILEINFO,
};
use windows::Win32::System::Com::{CoCreateInstance, CLSCTX_INPROC_SERVER};
use windows::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, OpenClipboard, SetClipboardData,
};
use windows::Win32::System::Memory::{GlobalAlloc, GlobalLock, GlobalUnlock, GMEM_MOVEABLE};
use windows::Win32::System::Registry::{
    RegCloseKey, RegCreateKeyExW, RegDeleteKeyW, RegDeleteValueW, RegOpenKeyExW, RegQueryValueExW,
    RegSetValueExW, HKEY, HKEY_CURRENT_USER, KEY_READ, KEY_WRITE, REG_OPTION_NON_VOLATILE, REG_SZ,
};
use windows::Win32::UI::Shell::{
    IApplicationAssociationRegistrationUI, ShellExecuteExW, ShellExecuteW, SEE_MASK_INVOKEIDLIST,
    SHELLEXECUTEINFOW,
};
use windows::Win32::UI::WindowsAndMessaging::*;

pub const CMD_FIT: usize = 1;
pub const CMD_ACTUAL: usize = 2;
pub const CMD_PREV: usize = 3;
pub const CMD_NEXT: usize = 4;
pub const CMD_COPY: usize = 5;
pub const CMD_LOCATION: usize = 6;
pub const CMD_PROPERTIES: usize = 7;
pub const CMD_FULLSCREEN: usize = 8;
pub const CMD_EXIT: usize = 9;
pub const CMD_DEFAULT: usize = 10;

const CF_DIB: u32 = 8;

fn menu_item(menu: HMENU, id: usize, text: &str) {
    let t = crate::win::wide(text);
    unsafe {
        let _ = AppendMenuW(menu, MF_STRING, id, PCWSTR(t.as_ptr()));
    }
}

/// Show the right-click menu and return the chosen command id (0 if cancelled).
pub fn popup_menu(hwnd: HWND, _has_file: bool) -> usize {
    unsafe {
        let Ok(menu) = CreatePopupMenu() else {
            return 0;
        };
        menu_item(menu, CMD_FIT, "Fit to Window\tSpace");
        menu_item(menu, CMD_ACTUAL, "Actual Size\t1");
        let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
        menu_item(menu, CMD_PREV, "Previous\tLeft");
        menu_item(menu, CMD_NEXT, "Next\tRight");
        let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
        menu_item(menu, CMD_COPY, "Copy Image");
        menu_item(menu, CMD_LOCATION, "Open File Location");
        menu_item(menu, CMD_PROPERTIES, "Properties");
        let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
        menu_item(menu, CMD_FULLSCREEN, "Fullscreen\tF11");
        menu_item(menu, CMD_DEFAULT, "Set as Default\u{2026}");
        menu_item(menu, CMD_EXIT, "Exit");

        let mut pt = windows::Win32::Foundation::POINT::default();
        let _ = GetCursorPos(&mut pt);

        let _ = SetForegroundWindow(hwnd);
        let picked = TrackPopupMenu(
            menu,
            TPM_RETURNCMD | TPM_RIGHTBUTTON,
            pt.x,
            pt.y,
            0,
            hwnd,
            None,
        );
        let _ = DestroyMenu(menu);
        let _ = PostMessageW(hwnd, WM_NULL, WPARAM(0), LPARAM(0));
        if picked.as_bool() {
            picked.0 as usize
        } else {
            0
        }
    }
}

/// Copy a premultiplied BGRA frame to the clipboard as a 32bpp DIB.
pub fn copy_image(w: u32, h: u32, pixels: &[u8]) -> bool {
    if w == 0 || h == 0 || pixels.len() < w as usize * h as usize * 4 {
        return false;
    }
    unsafe {
        if OpenClipboard(HWND::default()).is_err() {
            return false;
        }
        let _ = EmptyClipboard();

        let image_size = (w as usize * h as usize * 4) as u32;
        let header_size = std::mem::size_of::<windows::Win32::Graphics::Gdi::BITMAPINFOHEADER>();
        let total = header_size + image_size as usize;

        let Ok(mem) = GlobalAlloc(GMEM_MOVEABLE, total) else {
            let _ = CloseClipboard();
            return false;
        };
        let ptr = GlobalLock(mem) as *mut u8;
        if ptr.is_null() {
            let _ = CloseClipboard();
            return false;
        }

        let header = ptr as *mut windows::Win32::Graphics::Gdi::BITMAPINFOHEADER;
        (*header).biSize = header_size as u32;
        (*header).biWidth = w as i32;
        (*header).biHeight = h as i32;
        (*header).biPlanes = 1;
        (*header).biBitCount = 32;
        (*header).biCompression = 0; // BI_RGB
        (*header).biSizeImage = image_size;

        // DIB rows are bottom-up; alpha is forced opaque so viewers show something sane.
        let dst = ptr.add(header_size);
        for y in 0..h as usize {
            let src_row = &pixels[(h as usize - 1 - y) * w as usize * 4..][..w as usize * 4];
            let row = dst.add(y * w as usize * 4);
            for x in 0..w as usize {
                let s = &src_row[x * 4..x * 4 + 4];
                let d = row.add(x * 4);
                *d = s[0];
                *d.add(1) = s[1];
                *d.add(2) = s[2];
                *d.add(3) = 255;
            }
        }

        let _ = GlobalUnlock(mem);
        let ok = SetClipboardData(CF_DIB, HANDLE(mem.0)).is_ok();
        let _ = CloseClipboard();
        ok
    }
}

pub fn open_location(hwnd: HWND, file: &str) {
    let dir = std::path::Path::new(file)
        .parent()
        .map(|p| p.to_string_lossy().to_string())
        .unwrap_or_default();
    let verb = HSTRING::from("open");
    let target = HSTRING::from(dir);
    unsafe {
        ShellExecuteW(hwnd, &verb, &target, None, None, SW_SHOWNORMAL);
    }
}

pub fn show_properties(hwnd: HWND, file: &str) {
    unsafe {
        let verb = crate::win::wide("properties");
        let path = crate::win::wide(file);
        let mut info = SHELLEXECUTEINFOW {
            cbSize: std::mem::size_of::<SHELLEXECUTEINFOW>() as u32,
            fMask: SEE_MASK_INVOKEIDLIST,
            hwnd,
            lpVerb: PCWSTR(verb.as_ptr()),
            lpFile: PCWSTR(path.as_ptr()),
            nShow: SW_SHOW.0,
            ..Default::default()
        };
        let _ = ShellExecuteExW(&mut info);
    }
}

const PROGID: &str = "OboPhotoViewer.Image";
const EXTS: [&str; 15] = [
    "jpg", "jpeg", "jpe", "jfif", "png", "gif", "bmp", "ico", "tif", "tiff", "webp", "heic",
    "heif", "webm", "mp4",
];

/// Name used under `HKCU\Software\RegisteredApplications`; also the name the
/// Windows "Default apps" page lists.
pub const APP_REG_NAME: &str = "Obo Photo Viewer";
const CAPABILITIES_KEY: &str = "Software\\OboPhotoViewer\\Capabilities";
const REGISTERED_APPS_KEY: &str = "Software\\RegisteredApplications";
const PROGID_COMMAND_KEY: &str = "Software\\Classes\\OboPhotoViewer.Image\\shell\\open\\command";

/// Registered copy lives under `%APPDATA%\obo\obo-photo-viewer`, next to the
/// settings in `%APPDATA%\obo\opv`. Registering a stable path means moving or
/// deleting the exe the user downloaded does not break the associations.
const INSTALL_SUBDIR: [&str; 2] = ["obo", "obo-photo-viewer"];
const INSTALLED_EXE_NAME: &str = "OboPhotoViewer.exe";

/// {1968106D-F3B5-44CF-890E-116FCB9ECEF1}
const CLSID_APP_ASSOC_UI: GUID =
    GUID::from_u128(0x1968_106d_f3b5_44cf_890e_116f_cb9e_cef1);

fn reg_write_str(key: HKEY, name: PCWSTR, value: &str) -> bool {
    let wvalue = crate::win::wide(value);
    let bytes = unsafe {
        std::slice::from_raw_parts(wvalue.as_ptr() as *const u8, wvalue.len() * 2)
    };
    unsafe { RegSetValueExW(key, name, 0, REG_SZ, Some(bytes)) == WIN32_ERROR(0) }
}

fn create_key(path: &str) -> Option<HKEY> {
    let wpath = crate::win::wide(path);
    let mut key = HKEY::default();
    let err = unsafe {
        RegCreateKeyExW(
            HKEY_CURRENT_USER,
            PCWSTR(wpath.as_ptr()),
            0,
            PCWSTR::null(),
            REG_OPTION_NON_VOLATILE,
            KEY_WRITE,
            None,
            &mut key,
            None,
        )
    };
    (err == WIN32_ERROR(0)).then_some(key)
}

fn exe_path() -> String {
    std::env::current_exe()
        .map(|p| p.to_string_lossy().to_string())
        .unwrap_or_default()
}

/// `%APPDATA%\obo\obo-photo-viewer`, the directory the registered copy lives in.
pub fn install_dir() -> Option<PathBuf> {
    let base = std::env::var_os("APPDATA")?;
    Some(
        INSTALL_SUBDIR
            .iter()
            .fold(PathBuf::from(base), |p, s| p.join(s)),
    )
}

/// The exe path the registry should point at once installed.
pub fn installed_exe() -> Option<PathBuf> {
    install_dir().map(|d| d.join(INSTALLED_EXE_NAME))
}

/// Case-insensitive comparison, as the file system does on Windows.
fn same_path(a: &str, b: &str) -> bool {
    a.trim_end_matches(['\\', '/'])
        .eq_ignore_ascii_case(b.trim_end_matches(['\\', '/']))
}

/// True when the running exe sits on a removable or network drive. First-run
/// auto-install is skipped there: someone opening the viewer from a USB stick
/// or a share does not expect the host's profile and registry to be touched.
/// `--install` still works explicitly.
pub fn running_portable() -> bool {
    /// DRIVE_FIXED from winbase.h; the windows crate exposes the call without
    /// the drive-type constants.
    const DRIVE_FIXED: u32 = 3;

    let exe = exe_path();
    let Some(root) = drive_root(&exe) else {
        return true;
    };
    let wide = crate::win::wide(&root);
    unsafe { GetDriveTypeW(PCWSTR(wide.as_ptr())) != DRIVE_FIXED }
}

/// "X:\dir\app.exe" -> "X:\"; UNC paths have no local drive.
fn drive_root(path: &str) -> Option<String> {
    let bytes = path.as_bytes();
    if path.starts_with("\\\\") || path.starts_with("//") {
        return None;
    }
    if bytes.len() >= 3 && bytes[1] == b':' && bytes[0].is_ascii_alphabetic() {
        return Some(format!("{}:\\", bytes[0] as char));
    }
    None
}

// ------------------------------------------------------------ versions

/// This exe's version, straight from `Cargo.toml` (same value build.rs embeds
/// in the resource, so a file's RT_VERSION and its code always agree).
pub fn running_version() -> &'static str {
    env!("CARGO_PKG_VERSION")
}

/// "1.2.3-beta+build" -> ([1, 2, 3], Some("beta")). Build metadata is ignored.
fn split_version(v: &str) -> (Vec<u32>, Option<&str>) {
    let end = v
        .find(|c: char| !c.is_ascii_digit() && c != '.')
        .unwrap_or(v.len());
    let (nums, rest) = v.split_at(end);
    let nums = nums
        .split('.')
        .filter(|p| !p.is_empty())
        .map(|p| p.parse().unwrap_or(0))
        .collect();
    let pre = rest.strip_prefix('-').unwrap_or("");
    (nums, (!pre.is_empty()).then_some(pre))
}

/// Semver-ish ordering: numeric parts, then a pre-release is lower than the
/// release ("1.0.0-beta" < "1.0.0"), as Cargo orders them.
pub fn version_cmp(a: &str, b: &str) -> std::cmp::Ordering {
    use std::cmp::Ordering;
    let (an, ap) = split_version(a);
    let (bn, bp) = split_version(b);
    for i in 0..an.len().max(bn.len()) {
        let x = an.get(i).copied().unwrap_or(0);
        let y = bn.get(i).copied().unwrap_or(0);
        match x.cmp(&y) {
            Ordering::Equal => {}
            other => return other,
        }
    }
    match (ap, bp) {
        (None, None) => Ordering::Equal,
        (None, Some(_)) => Ordering::Greater,
        (Some(_), None) => Ordering::Less,
        (Some(x), Some(y)) => x.cmp(y),
    }
}

/// Version recorded in a file's RT_VERSION resource: the ProductVersion string
/// when present, otherwise the fixed file version.
fn file_version(path: &std::path::Path) -> Option<String> {
    let wpath = crate::win::wide(&path.to_string_lossy());
    let size = unsafe { GetFileVersionInfoSizeW(PCWSTR(wpath.as_ptr()), None) };
    if size == 0 {
        return None;
    }
    let mut buf = vec![0u8; size as usize];
    unsafe {
        GetFileVersionInfoW(PCWSTR(wpath.as_ptr()), 0, size, buf.as_mut_ptr() as *mut _).ok()?;
    }

    let mut ptr = std::ptr::null_mut();
    let mut len = 0u32;

    let product = crate::win::wide("\\StringFileInfo\\040904B0\\ProductVersion");
    if unsafe {
        VerQueryValueW(
            buf.as_ptr() as *const _,
            PCWSTR(product.as_ptr()),
            &mut ptr,
            &mut len,
        )
    }
    .as_bool()
        && !ptr.is_null()
        && len > 1
    {
        let wide = unsafe { std::slice::from_raw_parts(ptr as *const u16, len as usize) };
        let text: String = String::from_utf16_lossy(wide);
        let text = text.trim_end_matches('\0').trim().to_string();
        if !text.is_empty() {
            return Some(text);
        }
    }

    let root = crate::win::wide("\\");
    if unsafe {
        VerQueryValueW(
            buf.as_ptr() as *const _,
            PCWSTR(root.as_ptr()),
            &mut ptr,
            &mut len,
        )
    }
    .as_bool()
        && len as usize >= std::mem::size_of::<VS_FIXEDFILEINFO>()
        && !ptr.is_null()
    {
        let fixed = unsafe { &*(ptr as *const VS_FIXEDFILEINFO) };
        let (ms, ls) = (fixed.dwFileVersionMS, fixed.dwFileVersionLS);
        return Some(format!(
            "{}.{}.{}.{}",
            ms >> 16,
            ms & 0xFFFF,
            ls >> 16,
            ls & 0xFFFF
        ));
    }
    None
}

/// Copy the running exe into the install directory and return the path to
/// register. Falls back to the running exe if the copy cannot be made (no
/// APPDATA, read-only profile, the copy is running in another process).
///
/// An installed copy that is newer than the running exe is never replaced —
/// running an old download must not downgrade the registered viewer.
fn installed_path() -> (String, bool) {
    let current = exe_path();
    let (Some(dir), Some(target)) = (install_dir(), installed_exe()) else {
        return (current, false);
    };
    let target = target.to_string_lossy().to_string();
    if same_path(&current, &target) || current.is_empty() {
        return (current, false);
    }

    if let Some(installed) = file_version(std::path::Path::new(&target)) {
        if version_cmp(running_version(), &installed) == std::cmp::Ordering::Less {
            sweep_old(&dir);
            return (target, true);
        }
    }

    sweep_old(&dir);
    let copied = std::fs::create_dir_all(&dir).is_ok() && std::fs::copy(&current, &target).is_ok();
    if copied || std::path::Path::new(&target).exists() {
        (target, false)
    } else {
        (current, false)
    }
}

/// A previous uninstall-from-the-installed-copy could only rename the running
/// image (`OboPhotoViewer.exe.old`). Any later run that is not that process can
/// delete it.
fn sweep_old(dir: &std::path::Path) {
    let old = dir.join(format!("{INSTALLED_EXE_NAME}.old"));
    if old.exists() {
        let _ = std::fs::remove_file(&old);
    }
}

/// Extracts the exe from a `"<exe>" "%1"` command string.
fn parse_command_exe(cmd: &str) -> &str {
    let cmd = cmd.trim();
    if let Some(rest) = cmd.strip_prefix('"') {
        rest.find('"').map_or(rest, |end| &rest[..end])
    } else {
        cmd.find(" \"").map_or(cmd, |end| &cmd[..end])
    }
}

/// Reads the exe path currently registered for the ProgId, if any.
fn registered_exe() -> Option<String> {
    let path = crate::win::wide(PROGID_COMMAND_KEY);
    let mut key = HKEY::default();
    unsafe {
        if RegOpenKeyExW(
            HKEY_CURRENT_USER,
            PCWSTR(path.as_ptr()),
            0,
            KEY_READ,
            &mut key,
        ) != WIN32_ERROR(0)
        {
            return None;
        }
    }

    let mut buf = [0u16; 1024];
    let mut len = (buf.len() * 2) as u32;
    let status = unsafe {
        RegQueryValueExW(
            key,
            PCWSTR::null(),
            None,
            None,
            Some(buf.as_mut_ptr() as *mut u8),
            Some(&mut len),
        )
    };
    unsafe {
        let _ = RegCloseKey(key);
    }
    if status != WIN32_ERROR(0) {
        return None;
    }

    let chars = (len as usize / 2).min(buf.len());
    let cmd = String::from_utf16_lossy(&buf[..chars]);
    let exe = parse_command_exe(&cmd).to_string();
    (!exe.is_empty()).then_some(exe)
}

/// Is the registration still in place? Used to decide whether a launch has to
/// re-create the install (the user may have deleted the copy, or cleaned the
/// registry, while `p=1` still says "installed").
pub fn registration_intact() -> bool {
    installed_exe().is_some_and(|p| p.exists()) && registered_exe().is_some()
}

/// Re-point a stale registration. Runs on every launch: one registry read and,
/// only when the registered path is neither us nor the installed copy, a
/// rewrite. That covers "installed, then moved the exe" and "the copy was
/// deleted" without the user knowing anything happened. A no-op when the app
/// was never installed.
///
/// A newer exe launched from anywhere (a fresh download) upgrades the installed
/// copy; an older one leaves it alone, so a stray old copy cannot downgrade the
/// registered viewer.
pub fn ensure_registered() {
    let Some(registered) = registered_exe() else {
        return;
    };
    let current = exe_path();
    let target = installed_exe().map(|p| p.to_string_lossy().to_string());
    let target_exists = target
        .as_deref()
        .is_some_and(|t| std::path::Path::new(t).exists());
    let stale = !same_path(&registered, &current)
        && target
            .as_deref()
            .map_or(true, |t| !same_path(&registered, t) || !target_exists);
    let upgrade = target_exists
        && target
            .as_deref()
            .and_then(|t| file_version(std::path::Path::new(t)))
            .is_some_and(|t| version_cmp(running_version(), &t) == std::cmp::Ordering::Greater);
    if stale || upgrade {
        let _ = install_associations();
    }
}

fn reg_write(key: HKEY, name: &str, value: &str) -> bool {
    let wname = crate::win::wide(name);
    reg_write_str(key, PCWSTR(wname.as_ptr()), value)
}

/// Make the app a first-class entry in Settings > Default apps.
fn register_capabilities(exe: &str) -> bool {
    let Some(key) = create_key(CAPABILITIES_KEY) else {
        return false;
    };
    reg_write(key, "ApplicationName", APP_REG_NAME);
    reg_write(
        key,
        "ApplicationDescription",
        "Small, fast viewer for images, GIFs and video",
    );
    reg_write(key, "ApplicationIcon", &format!("\"{exe}\",0"));
    unsafe {
        let _ = RegCloseKey(key);
    }

    let Some(fa) = create_key(&format!("{CAPABILITIES_KEY}\\FileAssociations")) else {
        return false;
    };
    for ext in EXTS {
        reg_write(fa, &format!(".{ext}"), PROGID);
    }
    unsafe {
        let _ = RegCloseKey(fa);
    }

    let Some(ra) = create_key(REGISTERED_APPS_KEY) else {
        return false;
    };
    let ok = reg_write(ra, APP_REG_NAME, CAPABILITIES_KEY);
    unsafe {
        let _ = RegCloseKey(ra);
    }
    ok
}

/// Register, then open the UI where Windows lets the user confirm defaults.
///
/// An app cannot become the default handler on its own: since Windows 8 the
/// `.ext\UserChoice` key is hash-protected and `SetAppAsDefault` returns
/// E_ACCESSDENIED. Returns `true` when the app-scoped page opened, `false` when
/// we fell back to the generic Default apps page.
pub fn set_as_default() -> bool {
    let _ = install_associations();
    unsafe {
        let ui: windows::core::Result<IApplicationAssociationRegistrationUI> =
            CoCreateInstance(
                &CLSID_APP_ASSOC_UI,
                None::<&windows::core::IUnknown>,
                CLSCTX_INPROC_SERVER,
            );
        if let Ok(ui) = ui {
            let name = HSTRING::from(APP_REG_NAME);
            if ui.LaunchAdvancedAssociationUI(&name).is_ok() {
                return true;
            }
        }

        let verb = HSTRING::from("open");
        let target = HSTRING::from("ms-settings:defaultapps");
        ShellExecuteW(HWND::default(), &verb, &target, None, None, SW_SHOWNORMAL);
        false
    }
}

/// What `--install` did, for the message box.
pub struct Install {
    /// Path now written to the registry.
    pub path: PathBuf,
    /// An installed copy was newer than this exe and was left in place.
    pub kept_newer: bool,
}

/// Register a per-user ProgId and advertise it for the supported extensions.
///
/// The registered exe is the copy under `%APPDATA%\obo\obo-photo-viewer`, not
/// the one that was launched, so associations keep working if the download is
/// moved or deleted afterwards.
pub fn install_associations() -> Result<Install, String> {
    let (exe, kept_newer) = installed_path();
    if exe.is_empty() {
        return Err("cannot resolve exe path".into());
    }

    let base = format!("Software\\Classes\\{PROGID}");
    let Some(key) = create_key(&base) else {
        return Err("cannot create ProgId key".into());
    };
    reg_write_str(key, PCWSTR::null(), "Image file");
    unsafe {
        let _ = RegCloseKey(key);
    }

    for (sub, value) in [
        (format!("{base}\\DefaultIcon"), format!("\"{exe}\",0")),
        (
            format!("{base}\\shell\\open\\command"),
            format!("\"{exe}\" \"%1\""),
        ),
    ] {
        let Some(key) = create_key(&sub) else {
            return Err(format!("cannot create {sub}"));
        };
        reg_write_str(key, PCWSTR::null(), &value);
        unsafe {
            let _ = RegCloseKey(key);
        }
    }

    for ext in EXTS {
        let path = format!("Software\\Classes\\.{ext}\\OpenWithProgids");
        let Some(key) = create_key(&path) else {
            continue;
        };
        // Appear in "Open with" without stealing an existing default.
        let wname = crate::win::wide(PROGID);
        unsafe {
            let _ = RegSetValueExW(key, PCWSTR(wname.as_ptr()), 0, REG_SZ, None);
            let _ = RegCloseKey(key);
        }
    }

    register_capabilities(&exe);
    Ok(Install {
        path: PathBuf::from(exe),
        kept_newer,
    })
}

/// Remove the registered copy. Windows refuses to delete a process's own image,
/// but does allow renaming it, so an uninstall started from the installed copy
/// renames it to `.old` and the next install cleans that up.
fn remove_installed_copy() {
    let (Some(dir), Some(exe)) = (install_dir(), installed_exe()) else {
        return;
    };
    sweep_old(&dir);
    if !exe.exists() {
        let _ = std::fs::remove_dir(&dir);
        return;
    }
    if std::fs::remove_file(&exe).is_ok() {
        let _ = std::fs::remove_dir(&dir);
        return;
    }
    let old = dir.join(format!("{INSTALLED_EXE_NAME}.old"));
    if std::fs::rename(&exe, &old).is_ok() {
        return;
    }
    let path = crate::win::wide(&exe.to_string_lossy());
    unsafe {
        let _ = MoveFileExW(
            PCWSTR(path.as_ptr()),
            PCWSTR::null(),
            MOVEFILE_DELAY_UNTIL_REBOOT,
        );
    }
}

pub fn uninstall_associations() -> Result<(), String> {
    for ext in EXTS {
        let path = format!("Software\\Classes\\.{ext}\\OpenWithProgids");
        let wpath = crate::win::wide(&path);
        let mut key = HKEY::default();
        unsafe {
            if RegOpenKeyExW(
                HKEY_CURRENT_USER,
                PCWSTR(wpath.as_ptr()),
                0,
                KEY_WRITE,
                &mut key,
            ) == WIN32_ERROR(0)
            {
                let wname = crate::win::wide(PROGID);
                let _ = RegDeleteValueW(key, PCWSTR(wname.as_ptr()));
                let _ = RegCloseKey(key);
            }
        }
    }

    // Deepest keys first: regedit cannot remove a key that still has children.
    for sub in [
        format!("Software\\Classes\\{PROGID}\\shell\\open\\command"),
        format!("Software\\Classes\\{PROGID}\\shell\\open"),
        format!("Software\\Classes\\{PROGID}\\shell"),
        format!("Software\\Classes\\{PROGID}\\DefaultIcon"),
        format!("Software\\Classes\\{PROGID}"),
        format!("{CAPABILITIES_KEY}\\FileAssociations"),
        CAPABILITIES_KEY.to_string(),
        "Software\\OboPhotoViewer".to_string(),
    ] {
        let wpath = crate::win::wide(&sub);
        unsafe {
            let _ = RegDeleteKeyW(HKEY_CURRENT_USER, PCWSTR(wpath.as_ptr()));
        }
    }

    // Stop listing the app under Default apps.
    let wreg = crate::win::wide(REGISTERED_APPS_KEY);
    let mut key = HKEY::default();
    unsafe {
        if RegOpenKeyExW(
            HKEY_CURRENT_USER,
            PCWSTR(wreg.as_ptr()),
            0,
            KEY_WRITE,
            &mut key,
        ) == WIN32_ERROR(0)
        {
            let wname = crate::win::wide(APP_REG_NAME);
            let _ = RegDeleteValueW(key, PCWSTR(wname.as_ptr()));
            let _ = RegCloseKey(key);
        }
    }

    // Settings under %APPDATA%\obo\opv are kept: window size survives a
    // reinstall, and the file format is shared with the older viewer.
    remove_installed_copy();
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{drive_root, parse_command_exe, version_cmp};

    #[test]
    fn command_with_arg() {
        assert_eq!(
            parse_command_exe("\"C:\\Program Files\\Obo\\OboPhotoViewer.exe\" \"%1\""),
            "C:\\Program Files\\Obo\\OboPhotoViewer.exe"
        );
    }

    #[test]
    fn command_without_arg() {
        assert_eq!(
            parse_command_exe("\"C:\\Users\\me\\AppData\\Roaming\\obo\\a.exe\""),
            "C:\\Users\\me\\AppData\\Roaming\\obo\\a.exe"
        );
    }

    #[test]
    fn unquoted_command() {
        assert_eq!(
            parse_command_exe("C:\\Obo\\OboPhotoViewer.exe \"%1\""),
            "C:\\Obo\\OboPhotoViewer.exe"
        );
    }

    #[test]
    fn empty_command() {
        assert_eq!(parse_command_exe(""), "");
    }

    #[test]
    fn drive_roots() {
        assert_eq!(drive_root("X:\\dev\\OboPhotoViewer\\x.exe").as_deref(), Some("X:\\"));
        assert_eq!(drive_root("c:/tmp/x.exe").as_deref(), Some("c:\\"));
        assert_eq!(drive_root("\\\\server\\share\\x.exe"), None);
        assert_eq!(drive_root("relative\\x.exe"), None);
    }

    #[test]
    fn version_order() {
        use std::cmp::Ordering::{Equal, Greater, Less};
        assert_eq!(version_cmp("1.0.0", "1.0.0"), Equal);
        assert_eq!(version_cmp("1.0.1", "1.0.0"), Greater);
        assert_eq!(version_cmp("1.0", "1.0.0"), Equal);
        assert_eq!(version_cmp("2", "10"), Less);
        assert_eq!(version_cmp("1.10.0", "1.9.9"), Greater);
    }

    #[test]
    fn pre_release_is_older() {
        use std::cmp::Ordering::{Greater, Less};
        assert_eq!(version_cmp("1.0.0-beta", "1.0.0"), Less);
        assert_eq!(version_cmp("1.0.0", "1.0.0-beta"), Greater);
        assert_eq!(version_cmp("1.0.0-beta", "1.0.0-rc"), Less);
        assert_eq!(version_cmp("1.0.0+build7", "1.0.0"), std::cmp::Ordering::Equal);
    }
}
