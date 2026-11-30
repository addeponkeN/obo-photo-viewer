//! Direct2D rendering: one hwnd render target, one bitmap, one transform.

use std::ffi::c_void;

use windows::core::Result;
use windows::Foundation::Numerics::Matrix3x2;
use windows::Win32::Foundation::HWND;
use windows::Win32::Graphics::Direct2D::Common::*;
use windows::Win32::Graphics::Direct2D::*;
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;

pub const BG: D2D1_COLOR_F = D2D1_COLOR_F {
    r: 0.078,
    g: 0.078,
    b: 0.078,
    a: 1.0,
};

#[derive(Clone, Copy, PartialEq)]
pub enum Quality {
    Smooth,
    Pixels,
}

pub struct Renderer {
    factory: ID2D1Factory,
    rt: Option<ID2D1HwndRenderTarget>,
    bmp: Option<ID2D1Bitmap>,
    bmp_w: u32,
    bmp_h: u32,
}

impl Renderer {
    pub fn new() -> Result<Self> {
        let factory: ID2D1Factory =
            unsafe { D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None)? };
        Ok(Self {
            factory,
            rt: None,
            bmp: None,
            bmp_w: 0,
            bmp_h: 0,
        })
    }

    pub fn drop_target(&mut self) {
        self.rt = None;
        self.bmp = None;
        self.bmp_w = 0;
        self.bmp_h = 0;
    }

    /// Create or resize the render target. `w`/`h` are physical pixels.
    pub fn ensure(&mut self, hwnd: HWND, w: u32, h: u32) -> Result<()> {
        if w == 0 || h == 0 {
            return Ok(());
        }
        unsafe {
            if let Some(rt) = &self.rt {
                let size = rt.GetPixelSize();
                if size.width != w || size.height != h {
                    rt.Resize(&D2D_SIZE_U {
                        width: w,
                        height: h,
                    })?;
                }
                return Ok(());
            }
            let rt_props = D2D1_RENDER_TARGET_PROPERTIES {
                r#type: D2D1_RENDER_TARGET_TYPE_DEFAULT,
                pixelFormat: D2D1_PIXEL_FORMAT {
                    format: DXGI_FORMAT_B8G8R8A8_UNORM,
                    alphaMode: D2D1_ALPHA_MODE_IGNORE,
                },
                dpiX: 0.0,
                dpiY: 0.0,
                usage: D2D1_RENDER_TARGET_USAGE_NONE,
                minLevel: D2D1_FEATURE_LEVEL_DEFAULT,
            };
            let hwnd_props = D2D1_HWND_RENDER_TARGET_PROPERTIES {
                hwnd,
                pixelSize: D2D_SIZE_U {
                    width: w,
                    height: h,
                },
                presentOptions: D2D1_PRESENT_OPTIONS_NONE,
            };
            self.rt = Some(self.factory.CreateHwndRenderTarget(&rt_props, &hwnd_props)?);
            // Force a re-upload, bitmaps belong to the old target.
            self.bmp = None;
            self.bmp_w = 0;
            self.bmp_h = 0;
        }
        Ok(())
    }

    pub fn upload(&mut self, w: u32, h: u32, pixels: &[u8]) -> Result<()> {
        let Some(rt) = &self.rt else {
            return Ok(());
        };
        if w == 0 || h == 0 || pixels.len() < w as usize * h as usize * 4 {
            return Ok(());
        }
        unsafe {
            if let Some(bmp) = &self.bmp {
                if self.bmp_w == w && self.bmp_h == h {
                    bmp.CopyFromMemory(None, pixels.as_ptr() as *const c_void, w * 4)?;
                    return Ok(());
                }
            }
            let props = D2D1_BITMAP_PROPERTIES {
                pixelFormat: D2D1_PIXEL_FORMAT {
                    format: DXGI_FORMAT_B8G8R8A8_UNORM,
                    alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
                },
                dpiX: 96.0,
                dpiY: 96.0,
            };
            let bmp = rt.CreateBitmap(
                D2D_SIZE_U {
                    width: w,
                    height: h,
                },
                Some(pixels.as_ptr() as *const c_void),
                w * 4,
                &props,
            )?;
            self.bmp = Some(bmp);
            self.bmp_w = w;
            self.bmp_h = h;
        }
        Ok(())
    }

    pub fn has_bitmap(&self) -> bool {
        self.bmp.is_some()
    }

    /// Clear to the background colour, then draw the current bitmap (if any)
    /// with the given view transform.
    ///
    /// `rot` is in degrees (multiples of 90), `img` is the bitmap pixel size,
    /// `view` holds DIPs-per-pixel scale and the centre offset.
    pub fn draw(
        &mut self,
        vw: f64,
        vh: f64,
        scale: f64,
        ox: f64,
        oy: f64,
        rot: u32,
        quality: Quality,
    ) -> Result<()> {
        let Some(rt) = &self.rt else {
            return Ok(());
        };

        let interp = match quality {
            Quality::Smooth => D2D1_BITMAP_INTERPOLATION_MODE_LINEAR,
            Quality::Pixels => D2D1_BITMAP_INTERPOLATION_MODE_NEAREST_NEIGHBOR,
        };

        unsafe {
            // Paint the background even with nothing loaded yet, otherwise the
            // window stays unpainted and shows the desktop through it.
            rt.BeginDraw();
            rt.Clear(Some(&BG));
            if let Some(bmp) = &self.bmp {
                let (iw, ih) = (self.bmp_w as f64, self.bmp_h as f64);
                let theta = (rot % 360) as f64 * std::f64::consts::PI / 180.0;
                let (sn, c) = theta.sin_cos();
                let ps = scale;
                let tx = vw / 2.0 + ox;
                let ty = vh / 2.0 + oy;

                let m = Matrix3x2 {
                    M11: (c * ps) as f32,
                    M12: (sn * ps) as f32,
                    M21: (-sn * ps) as f32,
                    M22: (c * ps) as f32,
                    M31: (tx - ps * (c * iw / 2.0 - sn * ih / 2.0)) as f32,
                    M32: (ty - ps * (sn * iw / 2.0 + c * ih / 2.0)) as f32,
                };

                rt.SetTransform(&m);
                rt.DrawBitmap(bmp, None, 1.0, interp, None);
                rt.SetTransform(&Matrix3x2::identity());
            }
            rt.EndDraw(None, None)
        }
    }
}
