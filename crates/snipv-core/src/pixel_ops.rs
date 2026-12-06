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

fn srgb_to_linear_lut() -> &'static [f32; 256] {
    static LUT: std::sync::OnceLock<[f32; 256]> = std::sync::OnceLock::new();
    LUT.get_or_init(|| {
        std::array::from_fn(|i| {
            let s = i as f32 * (1.0 / 255.0);
            if s <= 0.04045 {
                s * (1.0 / 12.92)
            } else {
                ((s + 0.055) * (1.0 / 1.055)).powf(2.4)
            }
        })
    })
}

fn linear_to_srgb_lut() -> &'static [u8; 4097] {
    static LUT: std::sync::OnceLock<[u8; 4097]> = std::sync::OnceLock::new();
    LUT.get_or_init(|| {
        std::array::from_fn(|i| {
            let l = i as f32 * (1.0 / 4096.0);
            let s = if l <= 0.003_130_8 {
                l * 12.92
            } else {
                1.055 * l.powf(1.0 / 2.4) - 0.055
            };
            (s * 255.0).round().clamp(0.0, 255.0) as u8
        })
    })
}

#[inline]
fn srgb_u8_to_linear(v: u8) -> f32 {
    srgb_to_linear_lut()[v as usize]
}

#[inline]
fn linear_to_srgb_u8(lin: f32) -> u8 {
    let l = lin.clamp(0.0, 1.0);
    if l <= 0.003_130_8 {
        (l * (12.92 * 255.0)).round().clamp(0.0, 255.0) as u8
    } else {
        let idx = ((l * 4096.0).round() as usize).min(4096);
        linear_to_srgb_lut()[idx]
    }
}

/// Mitchell-Netravali cubic filter (`B = 1/3, C = 1/3`): crisp downscaled text without
/// Lanczos-3 dark/bright halo ringing.
#[inline]
fn mitchell_weight(dist: f64, inv_radius: f64) -> f64 {
    let t = dist.abs() * 2.0 * inv_radius;
    if t >= 2.0 {
        return 0.0;
    }
    let t2 = t * t;
    let t3 = t2 * t;
    if t < 1.0 {
        (7.0 * t3 - 12.0 * t2 + (16.0 / 3.0)) / 6.0
    } else {
        ((-7.0 / 3.0) * t3 + 12.0 * t2 - 20.0 * t + (32.0 / 3.0)) / 6.0
    }
}

struct ResampleTap {
    start: usize,
    weights: Vec<f32>,
}

fn build_mitchell_taps(src_len: usize, dst_len: usize) -> Vec<ResampleTap> {
    let scale = (dst_len as f64 / src_len as f64).min(1.0);
    let radius = (2.0 / scale).min(32.0);
    let inv_radius = 1.0 / radius;
    let ratio = src_len as f64 / dst_len as f64;
    let max_idx = (src_len - 1) as isize;

    let mut taps = Vec::with_capacity(dst_len);
    for d in 0..dst_len {
        let center = (d as f64 + 0.5) * ratio - 0.5;
        let first = (center - radius).ceil() as isize;
        let last = (center + radius).floor() as isize;
        let start = first.clamp(0, max_idx);
        let end = last.clamp(start, max_idx);

        let mut raw = Vec::with_capacity((end - start + 1) as usize);
        let mut sum = 0.0f64;
        for i in start..=end {
            let w = mitchell_weight(i as f64 - center, inv_radius);
            raw.push(w);
            sum += w;
        }
        let inv_sum = if sum.abs() > 1e-12 { 1.0 / sum } else { 0.0 };
        let weights: Vec<f32> = if inv_sum == 0.0 {
            let mut fallback = vec![0.0f32; raw.len()];
            let nearest = (center.round() as isize).clamp(start, end) - start;
            fallback[nearest as usize] = 1.0;
            fallback
        } else {
            raw.into_iter().map(|w| (w * inv_sum) as f32).collect()
        };
        taps.push(ResampleTap {
            start: start as usize,
            weights,
        });
    }
    taps
}

/// Resamples `src` to `dst_w × dst_h` using separable linear-light premultiplied
/// Mitchell-Netravali (`B = 1/3, C = 1/3`) filtering for crisp text without halo ringing.
pub fn resample_rgba_lanczos3(src: &RgbaBuffer, dst_w: u32, dst_h: u32) -> Option<RgbaBuffer> {
    if src.is_empty() || dst_w == 0 || dst_h == 0 {
        return None;
    }
    let src_expected = (src.width as usize)
        .checked_mul(src.height as usize)
        .and_then(|n| n.checked_mul(4))?;
    if src.data.len() < src_expected {
        return None;
    }
    let dst_len = (dst_w as usize)
        .checked_mul(dst_h as usize)
        .and_then(|n| n.checked_mul(4))?;

    if src.width == dst_w && src.height == dst_h {
        return Some(RgbaBuffer {
            width: src.width,
            height: src.height,
            data: src.data[..src_expected].to_vec(),
        });
    }

    let sw = src.width as usize;
    let sh = src.height as usize;
    let dw = dst_w as usize;
    let dh = dst_h as usize;

    let x_taps = build_mitchell_taps(sw, dw);
    let y_taps = build_mitchell_taps(sh, dh);

    // Horizontal pass -> linear premultiplied [r_lin*a, g_lin*a, b_lin*a, a] in f32.
    let mut horiz = vec![[0.0f32; 4]; dw * sh];
    for y in 0..sh {
        let src_row = y * sw * 4;
        let dst_row = y * dw;
        for (dx, tap) in x_taps.iter().enumerate() {
            let mut acc = [0.0f32; 4];
            for (k, &w) in tap.weights.iter().enumerate() {
                let s_off = src_row + (tap.start + k) * 4;
                let a = src.data[s_off + 3] as f32 * (1.0 / 255.0);
                let aw = a * w;
                acc[0] += srgb_u8_to_linear(src.data[s_off]) * aw;
                acc[1] += srgb_u8_to_linear(src.data[s_off + 1]) * aw;
                acc[2] += srgb_u8_to_linear(src.data[s_off + 2]) * aw;
                acc[3] += aw;
            }
            horiz[dst_row + dx] = acc;
        }
    }

    // Vertical pass -> un-premultiplied linear -> sRGB RGBA8.
    let mut out_data = vec![0u8; dst_len];
    for (dy, tap) in y_taps.iter().enumerate() {
        let out_row = dy * dw * 4;
        for dx in 0..dw {
            let mut acc = [0.0f32; 4];
            for (k, &w) in tap.weights.iter().enumerate() {
                let h = horiz[(tap.start + k) * dw + dx];
                acc[0] += h[0] * w;
                acc[1] += h[1] * w;
                acc[2] += h[2] * w;
                acc[3] += h[3] * w;
            }
            let a = acc[3].clamp(0.0, 1.0);
            let dst_off = out_row + dx * 4;
            if a <= 1e-4 {
                out_data[dst_off..dst_off + 4].fill(0);
            } else {
                let inv_a = 1.0 / a;
                out_data[dst_off] = linear_to_srgb_u8(acc[0] * inv_a);
                out_data[dst_off + 1] = linear_to_srgb_u8(acc[1] * inv_a);
                out_data[dst_off + 2] = linear_to_srgb_u8(acc[2] * inv_a);
                out_data[dst_off + 3] = (a * 255.0).round().clamp(0.0, 255.0) as u8;
            }
        }
    }

    Some(RgbaBuffer {
        width: dst_w,
        height: dst_h,
        data: out_data,
    })
}
