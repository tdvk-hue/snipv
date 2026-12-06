use serde::{Deserialize, Serialize};

use crate::pixel_ops::RectI;

/// Normalized RGBA color (`0.0..=1.0`).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Color {
    pub r: f64,
    pub g: f64,
    pub b: f64,
    pub a: f64,
}

impl Color {
    pub const fn rgba(r: f64, g: f64, b: f64, a: f64) -> Self {
        Self { r, g, b, a }
    }

    pub const fn rgb(r: f64, g: f64, b: f64) -> Self {
        Self { r, g, b, a: 1.0 }
    }

    pub fn from_hex(hex: &str) -> Option<Self> {
        let h = hex.trim().trim_start_matches('#');
        if !h.is_ascii() || (h.len() != 6 && h.len() != 8) {
            return None;
        }
        let r = u8::from_str_radix(&h[0..2], 16).ok()? as f64 / 255.0;
        let g = u8::from_str_radix(&h[2..4], 16).ok()? as f64 / 255.0;
        let b = u8::from_str_radix(&h[4..6], 16).ok()? as f64 / 255.0;
        let a = if h.len() == 8 {
            u8::from_str_radix(&h[6..8], 16).ok()? as f64 / 255.0
        } else {
            1.0
        };
        Some(Self { r, g, b, a })
    }

    pub fn to_hex(self) -> String {
        let r = (self.r.clamp(0.0, 1.0) * 255.0).round() as u8;
        let g = (self.g.clamp(0.0, 1.0) * 255.0).round() as u8;
        let b = (self.b.clamp(0.0, 1.0) * 255.0).round() as u8;
        format!("#{r:02X}{g:02X}{b:02X}")
    }
}

/// Curated Windows 11 Snipping Tool Ballpoint Pen swatch palette.
pub const PEN_PALETTE: &[(&str, Color)] = &[
    ("Red", Color::rgb(0.937, 0.267, 0.267)),
    ("Orange", Color::rgb(0.976, 0.451, 0.086)),
    ("Yellow", Color::rgb(0.918, 0.702, 0.031)),
    ("Green", Color::rgb(0.133, 0.773, 0.369)),
    ("Blue", Color::rgb(0.231, 0.510, 0.965)),
    ("Purple", Color::rgb(0.659, 0.333, 0.969)),
    ("Black", Color::rgb(0.067, 0.094, 0.153)),
    ("White", Color::rgb(0.980, 0.980, 0.980)),
];

/// Curated Windows 11 Highlighter swatch palette.
pub const HIGHLIGHTER_PALETTE: &[(&str, Color)] = &[
    ("Yellow", Color::rgba(1.0, 0.92, 0.23, 0.48)),
    ("Lime", Color::rgba(0.45, 0.94, 0.35, 0.46)),
    ("Cyan", Color::rgba(0.22, 0.85, 0.98, 0.46)),
    ("Pink", Color::rgba(0.98, 0.44, 0.72, 0.46)),
    ("Orange", Color::rgba(1.0, 0.62, 0.20, 0.46)),
];

/// Floating-point rectangle in image coordinates.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct RectF {
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
}

impl RectF {
    pub fn from_points(x0: f64, y0: f64, x1: f64, y1: f64) -> Self {
        let min_x = x0.min(x1);
        let min_y = y0.min(y1);
        let max_x = x0.max(x1);
        let max_y = y0.max(y1);
        Self {
            x: min_x,
            y: min_y,
            w: (max_x - min_x).max(0.0),
            h: (max_y - min_y).max(0.0),
        }
    }

    pub fn right(self) -> f64 {
        self.x + self.w
    }

    pub fn bottom(self) -> f64 {
        self.y + self.h
    }

    pub fn intersects(self, other: Self) -> bool {
        self.x < other.right()
            && self.right() > other.x
            && self.y < other.bottom()
            && self.bottom() > other.y
    }

    pub fn to_rect_i(self) -> RectI {
        RectI::from_points(self.x, self.y, self.right(), self.bottom())
    }

    pub fn translate(self, dx: f64, dy: f64) -> Self {
        Self {
            x: self.x + dx,
            y: self.y + dy,
            w: self.w,
            h: self.h,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ToolKind {
    Select,
    Pen,
    Highlighter,
    Arrow,
    Line,
    Rectangle,
    Ellipse,
    Text,
    Blur,
    Pixelate,
    StepNumber,
    Eraser,
    Crop,
    ColorPicker,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum Annotation {
    Pen {
        points: Vec<(f64, f64)>,
        color: Color,
        width: f64,
    },
    Highlighter {
        points: Vec<(f64, f64)>,
        color: Color,
        width: f64,
    },
    Line {
        start: (f64, f64),
        end: (f64, f64),
        color: Color,
        width: f64,
    },
    Arrow {
        start: (f64, f64),
        end: (f64, f64),
        color: Color,
        width: f64,
    },
    Rectangle {
        rect: RectF,
        color: Color,
        width: f64,
        fill: Option<Color>,
        radius: f64,
    },
    Ellipse {
        rect: RectF,
        color: Color,
        width: f64,
        fill: Option<Color>,
    },
    Text {
        pos: (f64, f64),
        text: String,
        color: Color,
        font_size: f64,
        pill_bg: bool,
    },
    Blur {
        rect: RectF,
        radius: u32,
    },
    Pixelate {
        rect: RectF,
        block_size: u32,
    },
    StepNumber {
        center: (f64, f64),
        number: u32,
        color: Color,
        radius: f64,
    },
}

impl Annotation {
    pub fn bounding_box(&self) -> RectF {
        match self {
            Annotation::Pen { points, width, .. }
            | Annotation::Highlighter { points, width, .. } => {
                if points.is_empty() {
                    return RectF { x: 0.0, y: 0.0, w: 0.0, h: 0.0 };
                }
                let mut min_x = f64::INFINITY;
                let mut min_y = f64::INFINITY;
                let mut max_x = f64::NEG_INFINITY;
                let mut max_y = f64::NEG_INFINITY;
                for &(x, y) in points {
                    min_x = min_x.min(x);
                    min_y = min_y.min(y);
                    max_x = max_x.max(x);
                    max_y = max_y.max(y);
                }
                let pad = width * 0.5;
                RectF {
                    x: min_x - pad,
                    y: min_y - pad,
                    w: (max_x - min_x) + width,
                    h: (max_y - min_y) + width,
                }
            }
            Annotation::Line { start, end, width, .. } => {
                let r = RectF::from_points(start.0, start.1, end.0, end.1);
                let pad = (*width).max(12.0);
                RectF {
                    x: r.x - pad,
                    y: r.y - pad,
                    w: r.w + pad * 2.0,
                    h: r.h + pad * 2.0,
                }
            }
            Annotation::Arrow { start, end, width, .. } => {
                let r = RectF::from_points(start.0, start.1, end.0, end.1);
                let len = dist(*start, *end);
                let head_half_w = crate::geometry::arrow_head_len(*width, len) * 0.52;
                let pad = head_half_w.max(*width * 0.5).max(12.0) + 2.0;
                RectF {
                    x: r.x - pad,
                    y: r.y - pad,
                    w: r.w + pad * 2.0,
                    h: r.h + pad * 2.0,
                }
            }
            Annotation::Rectangle { rect, width, .. }
            | Annotation::Ellipse { rect, width, .. } => {
                let pad = width * 0.5;
                RectF {
                    x: rect.x - pad,
                    y: rect.y - pad,
                    w: rect.w + width,
                    h: rect.h + width,
                }
            }
            Annotation::Text { pos, text, font_size, .. } => {
                let lines = text.split('\n').count().max(1) as f64;
                let max_chars = text
                    .split('\n')
                    .map(|l| l.chars().count())
                    .max()
                    .unwrap_or(1)
                    .max(1) as f64;
                let w = (max_chars * font_size * 0.60).max(font_size * 0.8) + 20.0;
                let h = lines * font_size * 1.32 + 12.0;
                RectF {
                    x: pos.0 - 10.0,
                    y: pos.1 - 6.0,
                    w,
                    h,
                }
            }
            Annotation::Blur { rect, .. } | Annotation::Pixelate { rect, .. } => *rect,
            Annotation::StepNumber { center, radius, .. } => RectF {
                x: center.0 - radius,
                y: center.1 - radius,
                w: radius * 2.0,
                h: radius * 2.0,
            },
        }
    }

    pub fn hit_test(&self, pt: (f64, f64), tolerance: f64) -> bool {
        match self {
            Annotation::Pen { points, width, .. }
            | Annotation::Highlighter { points, width, .. } => {
                let tol = tolerance + width * 0.5;
                if points.len() == 1 {
                    return dist(pt, points[0]) <= tol;
                }
                points
                    .windows(2)
                    .any(|w| point_to_segment_dist(pt, w[0], w[1]) <= tol)
            }
            Annotation::Line { start, end, width, .. } => {
                point_to_segment_dist(pt, *start, *end) <= tolerance + width * 0.5
            }
            Annotation::Arrow { start, end, width, .. } => {
                if point_to_segment_dist(pt, *start, *end) <= tolerance + width * 0.5 {
                    return true;
                }
                let dx = end.0 - start.0;
                let dy = end.1 - start.1;
                let len = (dx * dx + dy * dy).sqrt();
                if len <= 1.0 {
                    return false;
                }
                let ux = dx / len;
                let uy = dy / len;
                let head_len = crate::geometry::arrow_head_len(*width, len);
                let head_half_w = head_len * 0.52;
                let base = (end.0 - ux * head_len, end.1 - uy * head_len);
                let v0 = *end;
                let v1 = (base.0 - uy * head_half_w, base.1 + ux * head_half_w);
                let v2 = (base.0 + uy * head_half_w, base.1 - ux * head_half_w);
                point_in_triangle(pt, v0, v1, v2)
                    || point_to_segment_dist(pt, v0, v1) <= tolerance
                    || point_to_segment_dist(pt, v1, v2) <= tolerance
                    || point_to_segment_dist(pt, v2, v0) <= tolerance
            }
            Annotation::Rectangle { rect, width, fill, .. } => {
                if fill.is_some() {
                    return rect_contains_padded(*rect, pt, tolerance);
                }
                let tol = tolerance + width * 0.5;
                let outer = rect_contains_padded(*rect, pt, tol);
                let inner = rect.w > tol * 2.0
                    && rect.h > tol * 2.0
                    && rect_contains_padded(
                        RectF {
                            x: rect.x + tol,
                            y: rect.y + tol,
                            w: rect.w - tol * 2.0,
                            h: rect.h - tol * 2.0,
                        },
                        pt,
                        0.0,
                    );
                outer && !inner
            }
            Annotation::Ellipse { rect, width, fill, .. } => {
                if rect.w < 1.0 || rect.h < 1.0 {
                    return false;
                }
                let cx = rect.x + rect.w * 0.5;
                let cy = rect.y + rect.h * 0.5;
                let rx = (rect.w * 0.5).max(1.0);
                let ry = (rect.h * 0.5).max(1.0);
                let tol = tolerance + width * 0.5;
                let norm_outer = ((pt.0 - cx) / (rx + tol)).powi(2)
                    + ((pt.1 - cy) / (ry + tol)).powi(2);
                if fill.is_some() {
                    return norm_outer <= 1.0;
                }
                let rx_in = (rx - tol).max(0.5);
                let ry_in = (ry - tol).max(0.5);
                let norm_inner = if rx > tol && ry > tol {
                    ((pt.0 - cx) / rx_in).powi(2) + ((pt.1 - cy) / ry_in).powi(2)
                } else {
                    2.0
                };
                norm_outer <= 1.0 && norm_inner >= 1.0
            }
            Annotation::Text { .. }
            | Annotation::Blur { .. }
            | Annotation::Pixelate { .. } => rect_contains_padded(self.bounding_box(), pt, tolerance),
            Annotation::StepNumber { center, radius, .. } => {
                dist(pt, *center) <= radius + tolerance
            }
        }
    }

    pub fn translate(&mut self, dx: f64, dy: f64) {
        match self {
            Annotation::Pen { points, .. } | Annotation::Highlighter { points, .. } => {
                for p in points {
                    p.0 += dx;
                    p.1 += dy;
                }
            }
            Annotation::Line { start, end, .. } | Annotation::Arrow { start, end, .. } => {
                start.0 += dx;
                start.1 += dy;
                end.0 += dx;
                end.1 += dy;
            }
            Annotation::Rectangle { rect, .. }
            | Annotation::Ellipse { rect, .. }
            | Annotation::Blur { rect, .. }
            | Annotation::Pixelate { rect, .. } => {
                *rect = rect.translate(dx, dy);
            }
            Annotation::Text { pos, .. } => {
                pos.0 += dx;
                pos.1 += dy;
            }
            Annotation::StepNumber { center, .. } => {
                center.0 += dx;
                center.1 += dy;
            }
        }
    }

    /// Grab points for adjusting a shape after it was drawn.
    /// Lines/arrows: `[start, end]`. Boxes, ovals, blur and pixelate areas: the four corners
    /// clockwise from top-left. Free ink, text and step numbers have none (they only move).
    pub fn handles(&self) -> Vec<(f64, f64)> {
        match self {
            Annotation::Line { start, end, .. } | Annotation::Arrow { start, end, .. } => {
                vec![*start, *end]
            }
            Annotation::Rectangle { rect, .. }
            | Annotation::Ellipse { rect, .. }
            | Annotation::Blur { rect, .. }
            | Annotation::Pixelate { rect, .. } => vec![
                (rect.x, rect.y),
                (rect.right(), rect.y),
                (rect.right(), rect.bottom()),
                (rect.x, rect.bottom()),
            ],
            _ => Vec::new(),
        }
    }

    /// The point that stays put while `handle` is dragged: the other end of a line, or the
    /// opposite corner of a box.
    pub fn handle_anchor(&self, handle: usize) -> Option<(f64, f64)> {
        let h = self.handles();
        match h.len() {
            2 => h.get(1 - handle.min(1)).copied(),
            4 => h.get((handle + 2) % 4).copied(),
            _ => None,
        }
    }

    /// Moves `handle` to `to`, keeping `anchor` (from [`handle_anchor`](Self::handle_anchor),
    /// captured when the drag began) fixed. Returns `false` if the result would be too small.
    pub fn reshape(&mut self, handle: usize, anchor: (f64, f64), to: (f64, f64)) -> bool {
        if !anchor.0.is_finite() || !anchor.1.is_finite() || !to.0.is_finite() || !to.1.is_finite()
        {
            return false;
        }
        match self {
            Annotation::Line { start, end, .. } | Annotation::Arrow { start, end, .. } => {
                if dist(anchor, to) < 3.0 {
                    return false;
                }
                if handle == 0 {
                    *start = to;
                    *end = anchor;
                } else {
                    *start = anchor;
                    *end = to;
                }
                true
            }
            Annotation::Rectangle { rect, .. }
            | Annotation::Ellipse { rect, .. }
            | Annotation::Blur { rect, .. }
            | Annotation::Pixelate { rect, .. } => {
                let r = RectF::from_points(anchor.0, anchor.1, to.0, to.1);
                if r.w < 4.0 || r.h < 4.0 {
                    return false;
                }
                *rect = r;
                true
            }
            _ => false,
        }
    }

    pub fn intersects_rect(&self, crop: RectF) -> bool {
        self.bounding_box().intersects(crop)
    }

    /// Shifts annotation coordinates into a cropped photo's coordinate space.
    pub fn offset_for_crop(&mut self, crop_x: f64, crop_y: f64) {
        self.translate(-crop_x, -crop_y);
    }

    pub fn is_ink(&self) -> bool {
        matches!(
            self,
            Annotation::Pen { .. }
                | Annotation::Highlighter { .. }
                | Annotation::Line { .. }
                | Annotation::Arrow { .. }
                | Annotation::Rectangle { .. }
                | Annotation::Ellipse { .. }
                | Annotation::StepNumber { .. }
        )
    }
}

fn rect_contains_padded(r: RectF, pt: (f64, f64), pad: f64) -> bool {
    pt.0 >= r.x - pad
        && pt.0 <= r.right() + pad
        && pt.1 >= r.y - pad
        && pt.1 <= r.bottom() + pad
}

#[inline]
fn dist(a: (f64, f64), b: (f64, f64)) -> f64 {
    ((a.0 - b.0).powi(2) + (a.1 - b.1).powi(2)).sqrt()
}

fn point_to_segment_dist(p: (f64, f64), a: (f64, f64), b: (f64, f64)) -> f64 {
    let abx = b.0 - a.0;
    let aby = b.1 - a.1;
    let len_sq = abx * abx + aby * aby;
    if len_sq < 1e-9 {
        return dist(p, a);
    }
    let t = (((p.0 - a.0) * abx + (p.1 - a.1) * aby) / len_sq).clamp(0.0, 1.0);
    let proj = (a.0 + t * abx, a.1 + t * aby);
    dist(p, proj)
}

fn sign(p1: (f64, f64), p2: (f64, f64), p3: (f64, f64)) -> f64 {
    (p1.0 - p3.0) * (p2.1 - p3.1) - (p2.0 - p3.0) * (p1.1 - p3.1)
}

fn point_in_triangle(p: (f64, f64), a: (f64, f64), b: (f64, f64), c: (f64, f64)) -> bool {
    let d1 = sign(p, a, b);
    let d2 = sign(p, b, c);
    let d3 = sign(p, c, a);
    let has_neg = (d1 < 0.0) || (d2 < 0.0) || (d3 < 0.0);
    let has_pos = (d1 > 0.0) || (d2 > 0.0) || (d3 > 0.0);
    !(has_neg && has_pos)
}
