use serde::{Deserialize, Serialize};

/// Integer pixel rectangle in image coordinates.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct RectI {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
}

impl RectI {
    pub const fn new(x: i32, y: i32, w: i32, h: i32) -> Self {
        Self { x, y, w, h }
    }

    /// Creates a normalized positive-width/height rectangle from any two corners.
    pub fn from_points(x0: f64, y0: f64, x1: f64, y1: f64) -> Self {
        if !x0.is_finite() || !y0.is_finite() || !x1.is_finite() || !y1.is_finite() {
            return Self::new(0, 0, 0, 0);
        }
        let clamp_i32 = |v: f64| -> i32 {
            v.clamp(i32::MIN as f64, i32::MAX as f64) as i32
        };
        let min_x = clamp_i32(x0.min(x1).floor());
        let min_y = clamp_i32(y0.min(y1).floor());
        let max_x = clamp_i32(x0.max(x1).ceil());
        let max_y = clamp_i32(y0.max(y1).ceil());
        Self {
            x: min_x,
            y: min_y,
            w: max_x.saturating_sub(min_x).max(0),
            h: max_y.saturating_sub(min_y).max(0),
        }
    }

    pub fn right(self) -> i32 {
        self.x.saturating_add(self.w)
    }

    pub fn bottom(self) -> i32 {
        self.y.saturating_add(self.h)
    }

    pub fn is_empty(self) -> bool {
        self.w <= 0 || self.h <= 0
    }

    /// Clamps this rectangle to `[0..width, 0..height]`.
    pub fn clamp_to(self, width: u32, height: u32) -> Self {
        let max_w = width.min(i32::MAX as u32) as i32;
        let max_h = height.min(i32::MAX as u32) as i32;
        let x0 = self.x.clamp(0, max_w);
        let y0 = self.y.clamp(0, max_h);
        let x1 = self.right().clamp(x0, max_w);
        let y1 = self.bottom().clamp(y0, max_h);
        Self {
            x: x0,
            y: y0,
            w: x1 - x0,
            h: y1 - y0,
        }
    }

    pub fn intersect(self, other: Self) -> Self {
        let x0 = self.x.max(other.x);
        let y0 = self.y.max(other.y);
        let x1 = self.right().min(other.right());
        let y1 = self.bottom().min(other.bottom());
        let w = x1.saturating_sub(x0).max(0);
        let h = y1.saturating_sub(y0).max(0);
        if w == 0 || h == 0 {
            Self { x: 0, y: 0, w: 0, h: 0 }
        } else {
            Self { x: x0, y: y0, w, h }
        }
    }
}

/// Tightly packed RGBA8 pixel buffer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RgbaBuffer {
    pub width: u32,
    pub height: u32,
    pub data: Vec<u8>,
}

impl RgbaBuffer {
    pub fn new_empty(width: u32, height: u32) -> Self {
        let len = (width as usize)
            .saturating_mul(height as usize)
            .saturating_mul(4);
        Self {
            width,
            height,
            data: vec![0; len],
        }
    }

    pub fn from_rgba(width: u32, height: u32, data: Vec<u8>) -> Option<Self> {
        let expected = (width as usize)
            .checked_mul(height as usize)?
            .checked_mul(4)?;
        if data.len() != expected {
            return None;
        }
        Some(Self {
            width,
            height,
            data,
        })
    }

    pub fn is_empty(&self) -> bool {
        self.width == 0 || self.height == 0
    }

    #[inline]
    pub fn pixel(&self, x: u32, y: u32) -> [u8; 4] {
        let idx = ((y as usize) * (self.width as usize) + (x as usize)) * 4;
        [
            self.data[idx],
            self.data[idx + 1],
            self.data[idx + 2],
            self.data[idx + 3],
        ]
    }

    #[inline]
    pub fn set_pixel(&mut self, x: u32, y: u32, rgba: [u8; 4]) {
        let idx = ((y as usize) * (self.width as usize) + (x as usize)) * 4;
        self.data[idx..idx + 4].copy_from_slice(&rgba);
    }
}

/// Crops `buf` to `rect` (clamped to buffer bounds).
pub fn crop_rgba(buf: &RgbaBuffer, rect: RectI) -> RgbaBuffer {
    let r = rect.clamp_to(buf.width, buf.height);
    if r.is_empty() {
        return RgbaBuffer::new_empty(0, 0);
    }
    let out_w = r.w as u32;
    let out_h = r.h as u32;
    let mut out = RgbaBuffer::new_empty(out_w, out_h);
    let src_stride = (buf.width as usize) * 4;
    let dst_stride = (out_w as usize) * 4;
    let x_off = (r.x as usize) * 4;
    for row in 0..(out_h as usize) {
        let src_y = (r.y as usize) + row;
        let src_start = src_y * src_stride + x_off;
        let dst_start = row * dst_stride;
        out.data[dst_start..dst_start + dst_stride]
            .copy_from_slice(&buf.data[src_start..src_start + dst_stride]);
    }
    out
}

/// Crops `buf` to the bounding box of `polygon` with transparent pixels outside the polygon
/// (matching Windows 11 Freeform Snip output). Returns `None` if the polygon is degenerate.
pub fn freeform_mask_crop(buf: &RgbaBuffer, polygon: &[(f64, f64)]) -> Option<(RgbaBuffer, RectI)> {
    if buf.is_empty() || polygon.len() < 3 {
        return None;
    }
    let clean: Vec<(f64, f64)> = polygon
        .iter()
        .copied()
        .filter(|(x, y)| x.is_finite() && y.is_finite())
        .collect();
    if clean.len() < 3 {
        return None;
    }
    let mut min_x = f64::INFINITY;
    let mut min_y = f64::INFINITY;
    let mut max_x = f64::NEG_INFINITY;
    let mut max_y = f64::NEG_INFINITY;
    for &(px, py) in &clean {
        min_x = min_x.min(px);
        min_y = min_y.min(py);
        max_x = max_x.max(px);
        max_y = max_y.max(py);
    }
    let bbox = RectI::from_points(min_x, min_y, max_x, max_y).clamp_to(buf.width, buf.height);
    if bbox.w < 2 || bbox.h < 2 {
        return None;
    }

    let mut out = RgbaBuffer::new_empty(bbox.w as u32, bbox.h as u32);
    let mut any_inside = false;
    for dy in 0..bbox.h {
        let sy = (bbox.y + dy) as f64 + 0.5;
        for dx in 0..bbox.w {
            let sx = (bbox.x + dx) as f64 + 0.5;
            if point_in_polygon(sx, sy, &clean) {
                any_inside = true;
                let px = buf.pixel((bbox.x + dx) as u32, (bbox.y + dy) as u32);
                out.set_pixel(dx as u32, dy as u32, px);
            }
        }
    }
    if any_inside {
        Some((out, bbox))
    } else {
        None
    }
}

fn point_in_polygon(x: f64, y: f64, poly: &[(f64, f64)]) -> bool {
    let mut inside = false;
    let n = poly.len();
    let mut j = n - 1;
    for i in 0..n {
        let (xi, yi) = poly[i];
        let (xj, yj) = poly[j];
        let intersects = ((yi > y) != (yj > y))
            && (x < (xj - xi) * (y - yi) / ((yj - yi) + 1e-12) + xi);
        if intersects {
            inside = !inside;
        }
        j = i;
    }
    inside
}

/// Applies a fast 3-pass separable box blur (closely approximating Gaussian blur)
/// strictly inside `rect`.
pub fn box_blur_region(buf: &mut RgbaBuffer, rect: RectI, radius: u32) {
    let r = rect.clamp_to(buf.width, buf.height);
    if r.is_empty() || radius == 0 {
        return;
    }
    let rw = r.w as usize;
    let rh = r.h as usize;
    let rad = (radius as usize).min(rw.max(rh));
    if rad == 0 {
        return;
    }

    let mut work = vec![0u8; rw * rh * 4];
    let stride = (buf.width as usize) * 4;
    let x_off = (r.x as usize) * 4;
    for row in 0..rh {
        let src_start = ((r.y as usize) + row) * stride + x_off;
        let dst_start = row * rw * 4;
        work[dst_start..dst_start + rw * 4]
            .copy_from_slice(&buf.data[src_start..src_start + rw * 4]);
    }

    let mut tmp = vec![0u8; rw * rh * 4];
    for _pass in 0..3 {
        box_blur_horizontal(&work, &mut tmp, rw, rh, rad);
        box_blur_vertical(&tmp, &mut work, rw, rh, rad);
    }

    for row in 0..rh {
        let dst_start = ((r.y as usize) + row) * stride + x_off;
        let src_start = row * rw * 4;
        buf.data[dst_start..dst_start + rw * 4]
            .copy_from_slice(&work[src_start..src_start + rw * 4]);
    }
}

fn box_blur_horizontal(src: &[u8], dst: &mut [u8], w: usize, h: usize, rad: usize) {
    let win = (2 * rad + 1) as u32;
    for y in 0..h {
        let row = y * w * 4;
        let mut sum = [0u32; 4];
        for dx in -(rad as isize)..=(rad as isize) {
            let sx = dx.clamp(0, (w as isize) - 1) as usize;
            let idx = row + sx * 4;
            for c in 0..4 {
                sum[c] += src[idx + c] as u32;
            }
        }
        for x in 0..w {
            let out_idx = row + x * 4;
            for c in 0..4 {
                dst[out_idx + c] = (sum[c] / win) as u8;
            }
            let remove_x = (x as isize - rad as isize).clamp(0, (w as isize) - 1) as usize;
            let add_x = (x as isize + rad as isize + 1).clamp(0, (w as isize) - 1) as usize;
            let rem_idx = row + remove_x * 4;
            let add_idx = row + add_x * 4;
            for c in 0..4 {
                sum[c] = sum[c] + src[add_idx + c] as u32 - src[rem_idx + c] as u32;
            }
        }
    }
}

fn box_blur_vertical(src: &[u8], dst: &mut [u8], w: usize, h: usize, rad: usize) {
    let win = (2 * rad + 1) as u32;
    let row_bytes = w * 4;
    for x in 0..w {
        let col_off = x * 4;
        let mut sum = [0u32; 4];
        for dy in -(rad as isize)..=(rad as isize) {
            let sy = dy.clamp(0, (h as isize) - 1) as usize;
            let idx = sy * row_bytes + col_off;
            for c in 0..4 {
                sum[c] += src[idx + c] as u32;
            }
        }
        for y in 0..h {
            let out_idx = y * row_bytes + col_off;
            for c in 0..4 {
                dst[out_idx + c] = (sum[c] / win) as u8;
            }
            let remove_y = (y as isize - rad as isize).clamp(0, (h as isize) - 1) as usize;
            let add_y = (y as isize + rad as isize + 1).clamp(0, (h as isize) - 1) as usize;
            let rem_idx = remove_y * row_bytes + col_off;
            let add_idx = add_y * row_bytes + col_off;
            for c in 0..4 {
                sum[c] = sum[c] + src[add_idx + c] as u32 - src[rem_idx + c] as u32;
            }
        }
    }
}

/// Applies mosaic pixelation censorship inside `rect`.
pub fn pixelate_region(buf: &mut RgbaBuffer, rect: RectI, block_size: u32) {
    let r = rect.clamp_to(buf.width, buf.height);
    if r.is_empty() {
        return;
    }
    let max_dim = r.w.max(r.h).max(2) as u32;
    let bs = block_size.clamp(2, max_dim) as i32;
    let mut by = r.y;
    while by < r.bottom() {
        let bh = (r.bottom() - by).min(bs);
        let mut bx = r.x;
        while bx < r.right() {
            let bw = (r.right() - bx).min(bs);
            let mut sum = [0u64; 4];
            let count = (bw as u64) * (bh as u64);
            for y in by..(by + bh) {
                for x in bx..(bx + bw) {
                    let px = buf.pixel(x as u32, y as u32);
                    for c in 0..4 {
                        sum[c] += px[c] as u64;
                    }
                }
            }
            let avg = [
                (sum[0] / count) as u8,
                (sum[1] / count) as u8,
                (sum[2] / count) as u8,
                (sum[3] / count) as u8,
            ];
            for y in by..(by + bh) {
                for x in bx..(bx + bw) {
                    buf.set_pixel(x as u32, y as u32, avg);
                }
            }
            bx = bx.saturating_add(bs);
        }
        by = by.saturating_add(bs);
    }
}

/// Samples a single RGBA pixel safely.
pub fn sample_pixel(buf: &RgbaBuffer, x: i32, y: i32) -> Option<(u8, u8, u8, u8)> {
    if x < 0 || y < 0 || x >= buf.width as i32 || y >= buf.height as i32 {
        return None;
    }
    let [r, g, b, a] = buf.pixel(x as u32, y as u32);
    Some((r, g, b, a))
}

pub fn format_hex(r: u8, g: u8, b: u8) -> String {
    format!("#{r:02X}{g:02X}{b:02X}")
}
