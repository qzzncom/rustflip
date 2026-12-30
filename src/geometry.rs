//! Window coordinates are points. Edit coordinates always refer to the
//! oriented source bitmap, even on Retina and after the panel resizes.
pub type Pixels = (u32, u32);
pub type Crop = [u32; 4];
pub type XY = (f32, f32);

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Frame {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

#[derive(Clone, Copy, Default, Debug, PartialEq)]
pub struct Camera {
    /// Points per pixel, or zero for Fit.
    pub scale: f32,
    pub pan: XY,
}

impl Camera {
    pub fn frame(self, (w, h): Pixels, (vw, vh): XY, editing: bool) -> Frame {
        if w == 0 || h == 0 || vw < 1. || vh < 1. {
            return Frame::default();
        }
        let (w, h) = (w as f32, h as f32);
        let margin = if editing { 48. } else { 12. };
        let fit = ((vw - margin).max(1.) / w).min((vh - margin).max(1.) / h);
        let s = if editing || self.scale == 0. {
            fit
        } else {
            self.scale
        };
        let (w, h) = (w * s, h * s);
        let (x, y) = ((vw - w) / 2., (vh - h) / 2.);
        let dx = (-x).max(0.);
        let dy = (-y).max(0.);
        Frame {
            x: x + self.pan.0.clamp(-dx, dx),
            y: y + self.pan.1.clamp(-dy, dy),
            w,
            h,
        }
    }

    pub fn zoom(old: Frame, image: Pixels, view: XY, scale: f32, focus: XY) -> Self {
        if old.w <= 0. || old.h <= 0. {
            return Self::default();
        }
        let scale = scale.clamp(0.002, 32.);
        let (w, h) = (image.0 as f32 * scale, image.1 as f32 * scale);
        let x = focus.0 - (focus.0 - old.x) * w / old.w;
        let y = focus.1 - (focus.1 - old.y) * h / old.h;
        let (cx, cy) = ((view.0 - w) / 2., (view.1 - h) / 2.);
        let (dx, dy) = ((-cx).max(0.), (-cy).max(0.));
        Self {
            scale,
            pan: ((x - cx).clamp(-dx, dx), (y - cy).clamp(-dy, dy)),
        }
    }
}

impl Frame {
    pub fn region(self, [x, y, w, h]: Crop, (iw, ih): Pixels) -> Self {
        let sx = self.w / iw.max(1) as f32;
        let sy = self.h / ih.max(1) as f32;
        Self {
            x: self.x + x as f32 * sx,
            y: self.y + y as f32 * sy,
            w: w as f32 * sx,
            h: h as f32 * sy,
        }
    }
    pub fn to_pixel(self, p: XY, dims: Pixels) -> (i32, i32) {
        (
            ((p.0 - self.x) / self.w)
                .clamp(0., 1.)
                .mul_add(dims.0 as f32, 0.)
                .round() as i32,
            ((p.1 - self.y) / self.h)
                .clamp(0., 1.)
                .mul_add(dims.1 as f32, 0.)
                .round() as i32,
        )
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Selection {
    start: (i32, i32),
    original: Crop,
    op: Drag,
}
#[derive(Clone, Copy, Debug)]
enum Drag {
    Create,
    Move,
    Resize(i32, i32),
}

impl Selection {
    pub fn begin(image: Frame, dims: Pixels, crop: Crop, p: XY) -> Self {
        let box_ = image.region(crop, dims);
        let dx = p.0 - box_.x;
        let dy = p.1 - box_.y;
        let edge = |d: f32, l: f32| {
            if d.abs() < 11. {
                -1
            } else if (l - d).abs() < 11. {
                1
            } else {
                0
            }
        };
        let (a, b) = (edge(dx, box_.w), edge(dy, box_.h));
        let op = if (a != 0 || b != 0)
            && (-11. ..=box_.w + 11.).contains(&dx)
            && (-11. ..=box_.h + 11.).contains(&dy)
        {
            Drag::Resize(a, b)
        } else if crop != [0, 0, dims.0, dims.1] && dx > 0. && dy > 0. && dx < box_.w && dy < box_.h
        {
            Drag::Move
        } else {
            Drag::Create
        };
        Selection {
            start: image.to_pixel(p, dims),
            original: crop,
            op,
        }
    }
    pub fn update(self, image: Frame, dims: Pixels, p: XY) -> Crop {
        let [x, y, w, h] = self.original;
        // A Finder event can replace the document in the middle of a drag.
        if w == 0 || h == 0 || x.saturating_add(w) > dims.0 || y.saturating_add(h) > dims.1 {
            return [0, 0, dims.0, dims.1];
        }
        let (ix, iy) = self.start;
        let (px, py) = image.to_pixel(p, dims);
        let [x, y, w, h] = self.original.map(|v| v as i32);
        let (iw, ih) = (dims.0 as i32, dims.1 as i32);
        let mut q = [x, y, x + w, y + h];
        match self.op {
            Drag::Create => {
                if (ix - px).abs() < 2 || (iy - py).abs() < 2 {
                    return self.original;
                }
                q = [ix.min(px), iy.min(py), ix.max(px), iy.max(py)];
            }
            Drag::Move => {
                let left = (x + px - ix).clamp(0, iw - w);
                let top = (y + py - iy).clamp(0, ih - h);
                q = [left, top, left + w, top + h];
            }
            Drag::Resize(a, b) => {
                if a < 0 {
                    q[0] = (x + px - ix).clamp(0, x + w - 1)
                }
                if b < 0 {
                    q[1] = (y + py - iy).clamp(0, y + h - 1)
                }
                if a > 0 {
                    q[2] = (x + w + px - ix).clamp(x + 1, iw)
                }
                if b > 0 {
                    q[3] = (y + h + py - iy).clamp(y + 1, ih)
                }
            }
        }
        [q[0], q[1], q[2] - q[0], q[3] - q[1]].map(|v| v as u32)
    }
}

pub fn proportional(value: u32, from: u32, to: u32) -> u32 {
    let d = from.max(1) as u64;
    ((value as u64 * to as u64 + d / 2) / d).clamp(1, u32::MAX as u64) as u32
}

pub fn centered((w, h): Pixels, ratio: (u32, u32)) -> Crop {
    if ratio.0 == 0 || ratio.1 == 0 {
        return [0, 0, w, h];
    }
    let cw = w.min(proportional(h, ratio.1, ratio.0));
    let ch = h.min(proportional(w, ratio.0, ratio.1));
    [(w - cw) / 2, (h - ch) / 2, cw, ch]
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn selection_at_hidpi() {
        let size = (4000, 2000);
        let f = Frame {
            x: 20.,
            y: 60.,
            w: 1000.,
            h: 500.,
        };
        let s = Selection::begin(f, size, [0, 0, 4000, 2000], (820., 360.));
        let crop = s.update(f, size, (120., 110.));
        assert_eq!(crop, [400, 200, 2800, 1000]);
        assert_eq!(s.update(f, (60, 40), (5., 5.)), [0, 0, 60, 40]);
        let s = Selection::begin(f, size, crop, (500., 200.));
        assert_eq!(s.update(f, size, (2000., -500.)), [1200, 0, 2800, 1000]);
        let s = Selection::begin(f, size, crop, (820., 360.));
        assert_eq!(s.update(f, size, (100., 60.)), [400, 200, 1, 1]);
    }
    #[test]
    fn focus_and_margins() {
        let dims = (1600, 900);
        let v = (812., 462.);
        let f = Camera::default().frame(dims, v, false);
        let p = (260., 250.);
        let zoomed = Camera::zoom(f, dims, v, 1., p).frame(dims, v, false);
        assert_eq!(f.to_pixel(p, dims), zoomed.to_pixel(p, dims));
        assert_eq!(centered(dims, (1, 1)), [350, 0, 900, 900]);
        assert_eq!(proportional(1200, 1600, 900), 675);
    }
}
