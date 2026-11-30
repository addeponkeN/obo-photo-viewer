# Obo Photo Viewer

A tiny, fast image / GIF / video viewer for Windows. One static exe, no runtime,
no third-party libraries, no admin.

```
OboPhotoViewer.exe    ~400 KB    no prerequisites
```

## Numbers (measured on this machine, 24 MP JPEG)

| | old `OboPhotoViewerSlow` (.NET 4.7.2 / WPF) | this |
|---|---|---|
| exe | 187 KB | 400 KB |
| prerequisites | .NET Framework 4.8 | none |
| window on screen | ~380 ms warm, ~600 ms cold | **~20 ms** |
| first pixels | after WPF layout + full-res UI-thread decode | **~65 ms** |
| working set, image open | 273 MB | **39 MB** |
| working set, GIF playing | — | 43 MB |
| WebM / VP9 | not supported | Media Foundation, no extra runtime |

Timings include process start. `--benchmark` writes `first_paint_ms` to
`%TEMP%\obo-bench.log`.

## Controls

| Input | Action |
|---|---|
| wheel | zoom at the cursor (5 %–6400 %) |
| left drag | pan when zoomed; move the window when the image fits |
| `←` `→` / `PgUp` `PgDn` / mouse back-forward | previous / next file |
| `Space` | fit to window and centre |
| `1` | actual size (1:1 device pixels) |
| `F` / `F11` | fullscreen |
| `N` | nearest-neighbour sampling toggle |
| double-click | fit ↔ actual size |
| `F5` | rescan the folder |
| middle-click | close |
| `Esc` | leave fullscreen, else close |
| drag & drop | open a file |
| right-click | menu: fit, actual size, prev/next, copy image, open location, properties, fullscreen, exit |

Window size and position are remembered in `%APPDATA%\obo\opv\cache.opvs`
(same file and format as the original viewer).

## Formats

* Images: JPEG, PNG, BMP, ICO, TIFF, GIF, WebP, HEIC/HEIF, AVIF — through the
  Windows Imaging Component, so anything Windows itself can decode works.
  EXIF orientation is applied in the render transform (no re-encode, no extra
  file read).
* Animation: multi-frame GIF (and any other animated WIC format) with correct
  frame disposal, decoded at viewport size.
* Video: anything Media Foundation can play — MP4/H.264 out of the box,
  WebM/VP9 through the free Web Media Extensions (already present on this
  machine and on Windows 11).

Not supported: SVG, PSD, camera RAW (no Windows codec exists for them).

## Register / unregister

```
OboPhotoViewer.exe --install      # appears in "Open with" and in Settings > Default apps
OboPhotoViewer.exe --uninstall
```

`--install` copies the exe to `%APPDATA%\obo\obo-photo-viewer\OboPhotoViewer.exe`
and registers *that* path, so the file you downloaded can be moved or deleted
afterwards without breaking the associations. If the registry points somewhere
stale — you installed, then moved the exe, or deleted the copy — the next launch
re-points it silently; there is no prompt and no second confirmation.

`--uninstall` removes the registration and the copy; `%APPDATA%\obo\opv`
(window size and the one-time prompt flag) is kept, so a reinstall restores the
same window. Uninstalling from the installed copy itself cannot delete the
running image, so it renames it to `OboPhotoViewer.exe.old` and the next install
(or launch) sweeps it.

Versions are respected in both directions. The exe carries a normal
`VERSIONINFO` resource (Properties → Details shows 1.0.0), written from
`Cargo.toml`, so the version in the file and the version in the code cannot
disagree. Installing or launching an **older** exe than the copy already
installed leaves the copy untouched; launching a **newer** one upgrades the copy
and the registration on the spot. `--install` reports when it kept a newer copy
instead of overwriting it. In practice: download a new build, run it once, and
that is the build Windows keeps launching — the old download can be deleted.

Both write `HKCU` only: no admin, and no existing default is replaced.

### Setting it as the default viewer

Windows does not let an app make itself the default handler — since Windows 8 the
per-user `FileExts\.ext\UserChoice` key is hash-protected and the documented
`SetAppAsDefault` API returns `E_ACCESSDENIED`. Anything that "just sets it" is
forging that hash, which Windows resets and which is how malware behaves. So the
viewer does what a well-behaved app can do:

* `--install` registers a ProgId (pointing at the `%APPDATA%` copy),
  `OpenWithProgids` entries, a `Capabilities` block and a `RegisteredApplications`
  entry, which makes Obo Photo Viewer a named entry with its own icon in
  **Settings → Apps → Default apps**.
* **Set as Default…** (right-click menu, or `--defaults`) opens that page. If the
  older app-scoped dialog is available it is used first.
* The first launch asks once whether to do this; the answer is remembered
  (`p=1` in `cache.opvs`).

On Windows 10 1803+ the shell also rejects in-dialog registration from the
"Open with" picker (it shows *"go to Settings > Apps > Default apps"*), so the
viewer deliberately has no per-file "always use" shortcut — the Settings page is
the only place the choice can be made.

## Build

Requires rustup and the GNU toolchain (its linker ships with Rust, so no Visual
Studio / C++ workload is needed):

```
rustup default stable-x86_64-pc-windows-gnu
cargo build --release
```

`.cargo/config.toml` adds `+crt-static` for that target: the C runtime is linked
into the exe, which is why it needs no VC++ redistributable.

The exe lands in `target\release\OboPhotoViewer.exe`. `publish.ps1` copies it to
`dist\` and can run `--install` for you.

`cargo test` covers the view math (fit, clamp, zoom-at-cursor), Explorer-style
natural file ordering, association command parsing and version ordering.

Notes on the toolchain: the `windows` crate pinned here (0.58) links against
prebuilt import libraries, so no `dlltool` workaround is required. If you ever
upgrade to a `windows` version that uses `raw-dylib`, the GNU target will need a
`dlltool` that can find an assembler — the simplest fix on this machine is the
import-library shim already installed at `%USERPROFILE%\.cargo\bin\dlltool.exe`.

## How it is fast

* one bitmap, one transform, one `DrawBitmap` per frame — no layout passes on
  pan or zoom
* WIC decodes at viewport size on a worker thread (sub-linear cost for huge
  JPEGs) and re-decodes at native resolution only when you zoom past 1:1
* EXIF rotation lives in the matrix, so rotated photos cost nothing
* animation frames are composited once, at display size, and swapped by one timer
* settings are written once, on close — not on every resize like the old app
* no framework: Win32 message loop + Direct2D + WIC + mfplay only
* video plays in an overlay child window, so leaving a video restores the
  image instantly and Media Foundation never touches the image render path
