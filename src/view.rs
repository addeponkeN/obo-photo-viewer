//! View transform: fit, zoom-at-cursor, clamp. Pure math, no Win32.

/// Smallest/largest zoom in DIPs per image pixel. 64 DIP/px is 6400% at 96 DPI.
pub const MIN_SCALE: f64 = 0.01;
pub const MAX_SCALE: f64 = 64.0;

#[derive(Clone, Copy, Debug)]
pub struct View {
    /// DIPs per image pixel.
    pub scale: f64,
    /// Offset of the image centre from the viewport centre, in DIPs.
    pub ox: f64,
    pub oy: f64,
}

impl Default for View {
    fn default() -> Self {
        Self {
            scale: 1.0,
            ox: 0.0,
            oy: 0.0,
        }
    }
}

/// Size of the image after rotation, in image pixels.
pub fn eff_size(w: u32, h: u32, rot: u32) -> (f64, f64) {
    if rot % 180 == 90 {
        (h as f64, w as f64)
    } else {
        (w as f64, h as f64)
    }
}

pub fn fit_scale(img_w: u32, img_h: u32, rot: u32, vw: f64, vh: f64, dpi: f64) -> f64 {
    let (ew, eh) = eff_size(img_w, img_h, rot);
    if ew <= 0.0 || eh <= 0.0 || vw <= 0.0 || vh <= 0.0 {
        return 1.0;
    }
    let fit = (vw / ew).min(vh / eh);
    // Never upscale past 1 device pixel per image pixel.
    fit.min(1.0 / dpi).clamp(MIN_SCALE, MAX_SCALE)
}

/// Scale that maps one image pixel to one device pixel.
pub fn one_to_one(dpi: f64) -> f64 {
    (1.0 / dpi).clamp(MIN_SCALE, MAX_SCALE)
}

impl View {
    pub fn fit(&mut self, img_w: u32, img_h: u32, rot: u32, vw: f64, vh: f64, dpi: f64) {
        self.scale = fit_scale(img_w, img_h, rot, vw, vh, dpi);
        self.ox = 0.0;
        self.oy = 0.0;
    }

    /// Keep the image centred when it is smaller than the viewport, and prevent
    /// any empty gutter when it is larger.
    pub fn clamp(&mut self, img_w: u32, img_h: u32, rot: u32, vw: f64, vh: f64) {
        let (ew, eh) = eff_size(img_w, img_h, rot);
        let sw = ew * self.scale;
        let sh = eh * self.scale;

        if sw <= vw {
            self.ox = 0.0;
        } else {
            let lim = (sw - vw) / 2.0;
            self.ox = self.ox.clamp(-lim, lim);
        }

        if sh <= vh {
            self.oy = 0.0;
        } else {
            let lim = (sh - vh) / 2.0;
            self.oy = self.oy.clamp(-lim, lim);
        }
    }

    /// Multiply the zoom by `factor`, keeping the image point under the cursor fixed.
    pub fn zoom_at(
        &mut self,
        factor: f64,
        cursor: (f64, f64),
        vw: f64,
        vh: f64,
        img_w: u32,
        img_h: u32,
        rot: u32,
    ) {
        let old = self.scale;
        let new = (old * factor).clamp(MIN_SCALE, MAX_SCALE);
        if (new - old).abs() < f64::EPSILON {
            return;
        }

        // Vector from viewport centre to the cursor.
        let vx = cursor.0 - vw / 2.0;
        let vy = cursor.1 - vh / 2.0;
        let k = new / old;

        // o2 = v - (v - o) * k
        self.ox = vx - (vx - self.ox) * k;
        self.oy = vy - (vy - self.oy) * k;
        self.scale = new;
        self.clamp(img_w, img_h, rot, vw, vh);
    }

    pub fn is_zoomed(&self, img_w: u32, img_h: u32, rot: u32, vw: f64, vh: f64) -> bool {
        let (ew, eh) = eff_size(img_w, img_h, rot);
        ew * self.scale > vw + 0.5 || eh * self.scale > vh + 0.5
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fit_centres_and_does_not_upscale() {
        let mut v = View::default();
        v.scale = 4.0;
        v.ox = 55.0;
        v.fit(4000, 3000, 0, 1000.0, 1000.0, 1.0);
        assert!((v.scale - 0.25).abs() < 1e-9);
        assert_eq!((v.ox, v.oy), (0.0, 0.0));

        v.fit(10, 10, 0, 1000.0, 1000.0, 1.0);
        assert!((v.scale - 1.0).abs() < 1e-9);
    }

    #[test]
    fn fit_accounts_for_rotation() {
        let mut v = View::default();
        v.fit(4000, 1000, 90, 800.0, 800.0, 1.0);
        assert!((v.scale - 0.2).abs() < 1e-9);
    }

    #[test]
    fn clamp_prevents_gaps() {
        let mut v = View {
            scale: 1.0,
            ox: 10_000.0,
            oy: -10_000.0,
        };
        v.clamp(2000, 1500, 0, 800.0, 600.0);
        assert!((v.ox - 600.0).abs() < 1e-9);
        assert!((v.oy + 450.0).abs() < 1e-9);
    }

    #[test]
    fn zoom_keeps_point_under_cursor() {
        let mut v = View {
            scale: 0.5,
            ox: 0.0,
            oy: 0.0,
        };
        let cursor = (300.0, 200.0);
        let vw = 800.0;
        let vh = 600.0;
        // Image point under the cursor before zooming.
        let before = (
            (cursor.0 - vw / 2.0 - v.ox) / v.scale,
            (cursor.1 - vh / 2.0 - v.oy) / v.scale,
        );
        v.zoom_at(2.0, cursor, vw, vh, 4000, 4000, 0);
        let after = (
            (cursor.0 - vw / 2.0 - v.ox) / v.scale,
            (cursor.1 - vh / 2.0 - v.oy) / v.scale,
        );
        assert!((before.0 - after.0).abs() < 1e-6);
        assert!((before.1 - after.1).abs() < 1e-6);
    }
}
