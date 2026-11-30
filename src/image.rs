//! WIC based decoding: still images, plus composited frames for animations.

use std::cell::OnceCell;
use std::ffi::c_void;

use windows::core::{w, Interface, HSTRING, PROPVARIANT};
use windows::Win32::Foundation::GENERIC_READ;
use windows::Win32::Graphics::Imaging::*;
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED,
};

/// Cap on decoded animation memory. Frames beyond this are dropped.
const MAX_ANIM_BYTES: usize = 128 * 1024 * 1024;

pub struct Frame {
    pub pixels: Vec<u8>,
    pub delay_ms: u32,
}

pub struct Decoded {
    /// Size of the decoded bitmap (may be smaller than the file, when scaled).
    pub w: u32,
    pub h: u32,
    /// Native size of the source image.
    pub nat_w: u32,
    pub nat_h: u32,
    /// EXIF orientation, 1..=8.
    pub orientation: u16,
    /// Frame 0 followed by the remaining frames of an animation.
    pub frames: Vec<Frame>,
}

impl Decoded {
    pub fn is_animated(&self) -> bool {
        self.frames.len() > 1
    }
}

thread_local! {
    static FACTORY: OnceCell<IWICImagingFactory> = const { OnceCell::new() };
}

fn wic_factory() -> Result<IWICImagingFactory, String> {
    FACTORY.with(|cell| {
        if let Some(f) = cell.get() {
            return Ok(f.clone());
        }
        unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
            let factory: IWICImagingFactory =
                CoCreateInstance(&CLSID_WICImagingFactory2, None, CLSCTX_INPROC_SERVER)
                    .map_err(|e| format!("WIC factory: {e}"))?;
            let _ = cell.set(factory.clone());
            Ok(factory)
        }
    })
}

fn meta_u16(reader: &IWICMetadataQueryReader, name: windows::core::PCWSTR) -> Option<u16> {
    unsafe {
        let mut pv = PROPVARIANT::default();
        reader.GetMetadataByName(name, &mut pv).ok()?;
        u16::try_from(&pv).ok()
    }
}

unsafe fn source_pixels(
    factory: &IWICImagingFactory,
    src: &IWICBitmapSource,
    tw: u32,
    th: u32,
    nat_w: u32,
    nat_h: u32,
) -> Result<Vec<u8>, String> {
    let scaled: IWICBitmapSource = if tw != nat_w || th != nat_h {
        let scaler = factory
            .CreateBitmapScaler()
            .map_err(|e| format!("scaler: {e}"))?;
        scaler
            .Initialize(src, tw, th, WICBitmapInterpolationModeFant)
            .map_err(|e| format!("scaler init: {e}"))?;
        scaler.cast().map_err(|e| format!("scaler cast: {e}"))?
    } else {
        src.clone()
    };

    let converter = factory
        .CreateFormatConverter()
        .map_err(|e| format!("converter: {e}"))?;
    converter
        .Initialize(
            &scaled,
            &GUID_WICPixelFormat32bppPBGRA,
            WICBitmapDitherTypeNone,
            None,
            0.0,
            WICBitmapPaletteTypeCustom,
        )
        .map_err(|e| format!("converter init: {e}"))?;

    let mut buf = vec![0u8; tw as usize * th as usize * 4];
    converter
        .CopyPixels(std::ptr::null(), tw * 4, &mut buf)
        .map_err(|e| format!("copy pixels: {e}"))?;
    Ok(buf)
}

/// `src` over `dst`, both premultiplied BGRA.
fn blit_over(dst: &mut [u8], src: &[u8]) {
    let mut i = 0;
    while i + 3 < dst.len() {
        let a = src[i + 3] as u32;
        if a == 0 {
            // fully transparent source: keep destination
        } else if a == 255 {
            dst[i] = src[i];
            dst[i + 1] = src[i + 1];
            dst[i + 2] = src[i + 2];
            dst[i + 3] = 255;
        } else {
            let inv = 255 - a;
            for c in 0..3 {
                dst[i + c] = (src[i + c] as u32 + dst[i + c] as u32 * inv / 255).min(255) as u8;
            }
            dst[i + 3] = (a + dst[i + 3] as u32 * inv / 255).min(255) as u8;
        }
        i += 4;
    }
}

/// Decode `path`, scaled down to fit `max_w` x `max_h` device pixels when possible.
pub fn decode(path: &str, max_w: u32, max_h: u32) -> Result<Decoded, String> {
    unsafe { decode_inner(path, max_w.max(1), max_h.max(1)) }
}

unsafe fn decode_inner(path: &str, max_w: u32, max_h: u32) -> Result<Decoded, String> {
    let factory = wic_factory()?;
    let hpath = HSTRING::from(path);
    let decoder = factory
        .CreateDecoderFromFilename(
            &hpath,
            None,
            GENERIC_READ,
            WICDecodeMetadataCacheOnLoad,
        )
        .map_err(|e| format!("cannot open: {e}"))?;

    let first = decoder.GetFrame(0).map_err(|e| format!("no frame: {e}"))?;
    let first_src: IWICBitmapSource = first.cast().map_err(|e| format!("cast: {e}"))?;

    let (mut nat_w, mut nat_h) = (0u32, 0u32);
    first_src
        .GetSize(&mut nat_w, &mut nat_h)
        .map_err(|e| format!("size: {e}"))?;
    if nat_w == 0 || nat_h == 0 {
        return Err("empty image".into());
    }

    let orientation = first
        .GetMetadataQueryReader()
        .ok()
        .and_then(|r| meta_u16(&r, w!("/app1/ifd/{ushort=274}")))
        .filter(|v| (1..=8).contains(v))
        .unwrap_or(1);

    let swap = matches!(orientation, 5..=8);
    let (dw, dh) = if swap {
        (nat_h as f64, nat_w as f64)
    } else {
        (nat_w as f64, nat_h as f64)
    };
    let ratio = (max_w as f64 / dw).min(max_h as f64 / dh).min(1.0);
    let (tw, th) = (
        ((nat_w as f64 * ratio).round() as u32).max(1),
        ((nat_h as f64 * ratio).round() as u32).max(1),
    );

    let frame_count = decoder.GetFrameCount().unwrap_or(1).max(1);

    if frame_count == 1 {
        let pixels = source_pixels(&factory, &first_src, tw, th, nat_w, nat_h)?;
        return Ok(Decoded {
            w: tw,
            h: th,
            nat_w,
            nat_h,
            orientation,
            frames: vec![Frame { pixels, delay_ms: 0 }],
        });
    }

    // Animation: decode every frame, compositing disposals into a full canvas.
    let canvas_len = tw as usize * th as usize * 4;
    let budget_frames = (MAX_ANIM_BYTES / canvas_len.max(1)).max(1) as u32;
    let take = frame_count.min(budget_frames);

    let mut canvas = vec![0u8; canvas_len];
    let mut frames = Vec::with_capacity(take as usize);
    let mut last_disposal: Option<u16> = None;
    let mut saved: Option<Vec<u8>> = None;

    for i in 0..take {
        let frame = if i == 0 {
            first.clone()
        } else {
            decoder.GetFrame(i).map_err(|e| format!("frame {i}: {e}"))?
        };
        let src: IWICBitmapSource = frame.cast().map_err(|e| format!("cast: {e}"))?;

        let (mut fw, mut fh) = (0u32, 0u32);
        src.GetSize(&mut fw, &mut fh).map_err(|e| format!("size: {e}"))?;

        // Delay and disposal live in the graphic control extension block.
        let (delay_cs, disposal) = match frame.GetMetadataQueryReader() {
            Ok(r) => (
                meta_u16(&r, w!("/grctlext/Delay")).unwrap_or(10),
                meta_u16(&r, w!("/grctlext/Disposal")).unwrap_or(1),
            ),
            Err(_) => (10, 1),
        };

        match last_disposal {
            Some(2) => canvas.fill(0),
            Some(3) => {
                if let Some(s) = saved.take() {
                    canvas.copy_from_slice(&s);
                } else {
                    canvas.fill(0);
                }
            }
            _ => {}
        }
        if disposal == 3 {
            saved = Some(canvas.clone());
        }

        let px = source_pixels(&factory, &src, tw, th, fw, fh)?;
        if px.len() == canvas_len {
            blit_over(&mut canvas, &px);
        }
        frames.push(Frame {
            pixels: canvas.clone(),
            delay_ms: ((delay_cs as u32) * 10).clamp(20, 2000),
        });
        last_disposal = Some(disposal);
    }

    Ok(Decoded {
        w: tw,
        h: th,
        nat_w,
        nat_h,
        orientation,
        frames,
    })
}

/// Baseline offset for the render matrix from an EXIF orientation value.
pub fn orientation_degrees(o: u16) -> u32 {
    match o {
        3 | 4 => 180,
        5 | 6 => 90,
        7 | 8 => 270,
        _ => 0,
    }
}

/// True if the EXIF orientation mirrors the image. Only the rotations are
/// applied for now; mirrored quadrants are treated as plain rotation.
pub fn _unused(_: *const c_void) {}
