use serde::{Deserialize, Serialize};

use crate::pixel_ops::RectI;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum CaptureMode {
    Rectangle,
    Window,
    Fullscreen,
    Freeform,
}

impl CaptureMode {
    pub fn label(self) -> &'static str {
        match self {
            CaptureMode::Rectangle => "Rectangle",
            CaptureMode::Window => "Window",
            CaptureMode::Fullscreen => "Fullscreen",
            CaptureMode::Freeform => "Freeform",
        }
    }
}

/// Top-level window geometry exported by the GNOME Shell bridge in stage pixel coordinates.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WindowRect {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
    pub title: String,
    pub app_id: String,
}

impl WindowRect {
    pub fn to_rect_i(&self) -> RectI {
        RectI::new(self.x, self.y, self.w, self.h)
    }

    pub fn contains(&self, px: f64, py: f64) -> bool {
        px >= self.x as f64
            && px < self.x as f64 + self.w as f64
            && py >= self.y as f64
            && py < self.y as f64 + self.h as f64
    }
}

/// Returns the topmost (first) window containing `(x, y)`.
pub fn hit_test_window(windows: &[WindowRect], x: f64, y: f64) -> Option<usize> {
    windows.iter().position(|w| w.w > 0 && w.h > 0 && w.contains(x, y))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CropHandle {
    Nw,
    N,
    Ne,
    E,
    Se,
    S,
    Sw,
    W,
    Move,
    None,
}

pub fn hit_test_crop_handle(
    crop: RectI,
    img_pt: (f64, f64),
    handle_radius: f64,
) -> CropHandle {
    let x0 = crop.x as f64;
    let y0 = crop.y as f64;
    let x1 = crop.right() as f64;
    let y1 = crop.bottom() as f64;

    let near = |ax: f64, ay: f64| -> bool {
        (img_pt.0 - ax).abs() <= handle_radius && (img_pt.1 - ay).abs() <= handle_radius
    };

    if near(x0, y0) {
        CropHandle::Nw
    } else if near(x1, y0) {
        CropHandle::Ne
    } else if near(x1, y1) {
        CropHandle::Se
    } else if near(x0, y1) {
        CropHandle::Sw
    } else if (img_pt.1 - y0).abs() <= handle_radius
        && img_pt.0 >= x0 - handle_radius
        && img_pt.0 <= x1 + handle_radius
    {
        CropHandle::N
    } else if (img_pt.0 - x1).abs() <= handle_radius
        && img_pt.1 >= y0 - handle_radius
        && img_pt.1 <= y1 + handle_radius
    {
        CropHandle::E
    } else if (img_pt.1 - y1).abs() <= handle_radius
        && img_pt.0 >= x0 - handle_radius
        && img_pt.0 <= x1 + handle_radius
    {
        CropHandle::S
    } else if (img_pt.0 - x0).abs() <= handle_radius
        && img_pt.1 >= y0 - handle_radius
        && img_pt.1 <= y1 + handle_radius
    {
        CropHandle::W
    } else if img_pt.0 >= x0 && img_pt.0 <= x1 && img_pt.1 >= y0 && img_pt.1 <= y1 {
        CropHandle::Move
    } else {
        CropHandle::None
    }
}

pub const MIN_CROP_SIZE: i32 = 16;

/// `clamp` that can never panic: the release build aborts on a panic, and `i32::clamp` /
/// `f64::clamp` panic when `lo > hi` (which happens with tiny pictures or short strokes).
/// When the range is empty, `lo` wins.
#[inline]
pub fn clamp_safe<T: PartialOrd + Copy>(v: T, lo: T, hi: T) -> T {
    let hi = if hi < lo { lo } else { hi };
    if v < lo {
        lo
    } else if v > hi {
        hi
    } else {
        v
    }
}

/// Length of an arrow's head for a shaft of `width` drawn over `len` pixels: normally
/// `3.8 × width` (at least 14), but never more than 55 % of a short arrow.
pub fn arrow_head_len(width: f64, len: f64) -> f64 {
    (width * 3.8).max(14.0).min((len * 0.55).max(0.0))
}

/// Applies a drag delta `(dx, dy)` to `start_crop` for `handle`, clamping strictly inside
/// `[0..img_w, 0..img_h]` with at least `MIN_CROP_SIZE × MIN_CROP_SIZE`.
pub fn apply_crop_drag(
    start_crop: RectI,
    handle: CropHandle,
    dx: i32,
    dy: i32,
    img_w: u32,
    img_h: u32,
) -> RectI {
    let bound_w = img_w.min(i32::MAX as u32) as i32;
    let bound_h = img_h.min(i32::MAX as u32) as i32;
    let min_w = MIN_CROP_SIZE.min(bound_w);
    let min_h = MIN_CROP_SIZE.min(bound_h);

    if handle == CropHandle::Move {
        let nx = clamp_safe(
            start_crop.x.saturating_add(dx),
            0,
            bound_w.saturating_sub(start_crop.w).max(0),
        );
        let ny = clamp_safe(
            start_crop.y.saturating_add(dy),
            0,
            bound_h.saturating_sub(start_crop.h).max(0),
        );
        return RectI::new(nx, ny, start_crop.w, start_crop.h);
    }

    let mut left = start_crop.x;
    let mut top = start_crop.y;
    let mut right = start_crop.right();
    let mut bottom = start_crop.bottom();

    match handle {
        CropHandle::Nw => {
            left = clamp_safe(left.saturating_add(dx), 0, right.saturating_sub(min_w));
            top = clamp_safe(top.saturating_add(dy), 0, bottom.saturating_sub(min_h));
        }
        CropHandle::N => {
            top = clamp_safe(top.saturating_add(dy), 0, bottom.saturating_sub(min_h));
        }
        CropHandle::Ne => {
            right = clamp_safe(right.saturating_add(dx), left.saturating_add(min_w), bound_w);
            top = clamp_safe(top.saturating_add(dy), 0, bottom.saturating_sub(min_h));
        }
        CropHandle::E => {
            right = clamp_safe(right.saturating_add(dx), left.saturating_add(min_w), bound_w);
        }
        CropHandle::Se => {
            right = clamp_safe(right.saturating_add(dx), left.saturating_add(min_w), bound_w);
            bottom = clamp_safe(bottom.saturating_add(dy), top.saturating_add(min_h), bound_h);
        }
        CropHandle::S => {
            bottom = clamp_safe(bottom.saturating_add(dy), top.saturating_add(min_h), bound_h);
        }
        CropHandle::Sw => {
            left = clamp_safe(left.saturating_add(dx), 0, right.saturating_sub(min_w));
            bottom = clamp_safe(bottom.saturating_add(dy), top.saturating_add(min_h), bound_h);
        }
        CropHandle::W => {
            left = clamp_safe(left.saturating_add(dx), 0, right.saturating_sub(min_w));
        }
        CropHandle::Move | CropHandle::None => {}
    }

    RectI::new(
        left,
        top,
        right.saturating_sub(left).max(0),
        bottom.saturating_sub(top).max(0),
    )
}

/// Snaps a line or arrow endpoint to 15-degree increments when `Shift` is held.
pub fn constrain_shift_line(start: (f64, f64), end: (f64, f64)) -> (f64, f64) {
    let dx = end.0 - start.0;
    let dy = end.1 - start.1;
    let len = (dx * dx + dy * dy).sqrt();
    if len < 1e-6 {
        return end;
    }
    let angle = dy.atan2(dx);
    let step = std::f64::consts::PI / 12.0; // 15°
    let snapped = (angle / step).round() * step;
    (start.0 + len * snapped.cos(), start.1 + len * snapped.sin())
}

/// Snaps a rectangle or ellipse drag endpoint to a square/circle when `Shift` is held.
pub fn constrain_shift_rect(start: (f64, f64), end: (f64, f64)) -> (f64, f64) {
    let dx = end.0 - start.0;
    let dy = end.1 - start.1;
    let side = dx.abs().max(dy.abs());
    let sx = if dx >= 0.0 { 1.0 } else { -1.0 };
    let sy = if dy >= 0.0 { 1.0 } else { -1.0 };
    (start.0 + side * sx, start.1 + side * sy)
}

/// Maps between image coordinates `(0..img_w, 0..img_h)` and widget coordinates.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ViewportTransform {
    pub img_w: f64,
    pub img_h: f64,
    pub widget_w: f64,
    pub widget_h: f64,
    pub scale: f64,
    pub offset_x: f64,
    pub offset_y: f64,
}

impl ViewportTransform {
    /// Computes a centered transform fitting the image cleanly inside the widget at `zoom = 1.0`,
    /// or scaled by `zoom` with `pan` offset in widget pixels.
    pub fn compute(
        img_w: u32,
        img_h: u32,
        widget_w: f64,
        widget_h: f64,
        padding: f64,
        zoom: f64,
        pan: (f64, f64),
    ) -> Self {
        Self::compute_with_max_fit(img_w, img_h, widget_w, widget_h, padding, zoom, pan, 1.0)
    }

    /// Like [`compute`](Self::compute), but lets the caller cap the "fit" scale. On a display
    /// scaled to 125 % the cap is `1 / 1.25`, so one screenshot pixel lands on exactly one
    /// physical pixel and the picture stays perfectly sharp.
    #[allow(clippy::too_many_arguments)]
    pub fn compute_with_max_fit(
        img_w: u32,
        img_h: u32,
        widget_w: f64,
        widget_h: f64,
        padding: f64,
        zoom: f64,
        pan: (f64, f64),
        max_fit_scale: f64,
    ) -> Self {
        let iw = (img_w as f64).max(1.0);
        let ih = (img_h as f64).max(1.0);
        let widget_w = if widget_w.is_finite() { widget_w } else { 1.0 };
        let widget_h = if widget_h.is_finite() { widget_h } else { 1.0 };
        let padding = if padding.is_finite() { padding.max(0.0) } else { 0.0 };
        let max_fit_scale = if max_fit_scale.is_finite() {
            max_fit_scale.max(0.05)
        } else {
            1.0
        };
        let zoom = if zoom.is_finite() {
            zoom.clamp(0.1, 16.0)
        } else {
            1.0
        };
        let pan_x = if pan.0.is_finite() { pan.0 } else { 0.0 };
        let pan_y = if pan.1.is_finite() { pan.1 } else { 0.0 };

        let avail_w = (widget_w - padding * 2.0).max(1.0);
        let avail_h = (widget_h - padding * 2.0).max(1.0);
        let fit_scale = (avail_w / iw).min(avail_h / ih).min(max_fit_scale);
        let scale = (fit_scale * zoom).max(0.05);
        let draw_w = iw * scale;
        let draw_h = ih * scale;
        let offset_x = (widget_w - draw_w) * 0.5 + pan_x;
        let offset_y = (widget_h - draw_h) * 0.5 + pan_y;
        Self {
            img_w: iw,
            img_h: ih,
            widget_w,
            widget_h,
            scale,
            offset_x,
            offset_y,
        }
    }

    #[inline]
    pub fn image_to_widget(&self, pt: (f64, f64)) -> (f64, f64) {
        (
            self.offset_x + pt.0 * self.scale,
            self.offset_y + pt.1 * self.scale,
        )
    }

    #[inline]
    pub fn widget_to_image(&self, pt: (f64, f64)) -> (f64, f64) {
        (
            (pt.0 - self.offset_x) / self.scale,
            (pt.1 - self.offset_y) / self.scale,
        )
    }

    pub fn image_rect_on_widget(&self) -> (f64, f64, f64, f64) {
        (
            self.offset_x,
            self.offset_y,
            self.img_w * self.scale,
            self.img_h * self.scale,
        )
    }
}

/// Computes the ideal logical `(width, height)` for the editor window so it hugs the picture
/// without empty side/top bars on tall, wide, or freshly cropped snips.
#[allow(clippy::too_many_arguments)]
pub fn fit_window_for_image(
    img_w: u32,
    img_h: u32,
    scale: f64,
    mon_w: i32,
    mon_h: i32,
    min_w: i32,
    min_h: i32,
    pad: i32,
    chrome_h: i32,
) -> (i32, i32) {
    let s = if scale.is_finite() { scale.max(0.25) } else { 1.0 };
    let max_w = ((mon_w as f64) * 0.88).round().max(320.0) as i32;
    let max_h = ((mon_h as f64) * 0.86).round().max(260.0) as i32;
    let pad = pad.max(0);
    let chrome_h = chrome_h.max(0);
    let eff_min_w = clamp_safe(min_w, 320, max_w);
    let eff_min_h = clamp_safe(min_h, 260, max_h);

    let avail_max_w = max_w.saturating_sub(pad).max(64) as f64;
    let avail_max_h = max_h.saturating_sub(pad).saturating_sub(chrome_h).max(64) as f64;

    let lw = (img_w.max(1) as f64) / s;
    let lh = (img_h.max(1) as f64) / s;
    let fit = (avail_max_w / lw).min(avail_max_h / lh).min(1.0);

    let draw_w = (lw * fit).ceil() as i32;
    let draw_h = (lh * fit).ceil() as i32;

    let w = clamp_safe(draw_w.saturating_add(pad), eff_min_w, max_w);
    let h = clamp_safe(draw_h.saturating_add(pad).saturating_add(chrome_h), eff_min_h, max_h);
    (w, h)
}
