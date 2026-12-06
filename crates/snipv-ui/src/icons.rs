//! SnipV's own icon set, drawn with Cairo on a 20 × 20 grid.
//!
//! Drawing the icons ourselves (instead of using emoji / Unicode glyphs or theme icons)
//! keeps every button the same weight and size, follows the button's text colour
//! automatically (hover, disabled, dark/light), and stays crisp at any display scale.

use gtk::prelude::*;
use gtk::cairo;
use snipv_core::Color;
use std::cell::Cell;
use std::f64::consts::{FRAC_PI_2, PI, TAU};
use std::rc::Rc;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Icon {
    AppLogo,
    WinMinimize,
    WinMaximize,
    WinRestore,
    Camera,
    Video,
    CaptureRect,
    CaptureWindow,
    CaptureFull,
    CaptureFreeform,
    Shapes,
    Overflow,
    Plus,
    Minus,
    Cursor,
    Pen,
    Highlighter,
    Eraser,
    Text,
    Arrow,
    Line,
    Rect,
    Ellipse,
    Step,
    Blur,
    Pixelate,
    Crop,
    Picker,
    Undo,
    Redo,
    Copy,
    Save,
    More,
    Chevron,
    Close,
    Check,
    Trash,
    Folder,
    Print,
    Timer,
    Share,
    Image,
    TextScan,
    Speaker,
    Mic,
    Stop,
    Scissors,
    RecordDot,
}

/// A small icon widget whose glyph (and optional colour bar) can be swapped at runtime.
#[derive(Clone)]
pub struct IconView {
    pub widget: gtk::DrawingArea,
    kind: Rc<Cell<Icon>>,
    accent: Rc<Cell<Option<Color>>>,
}

impl IconView {
    pub fn new(kind: Icon) -> Self {
        let (w, h) = if kind == Icon::Chevron { (10, 20) } else { (20, 20) };
        Self::new_sized(kind, w, h)
    }

    pub fn new_sized(kind: Icon, width: i32, height: i32) -> Self {
        let da = gtk::DrawingArea::new();
        da.set_content_width(width);
        da.set_content_height(height);
        da.set_halign(gtk::Align::Center);
        da.set_valign(gtk::Align::Center);
        da.set_can_target(false);
        da.add_css_class("sv-icon");

        let kind = Rc::new(Cell::new(kind));
        let accent: Rc<Cell<Option<Color>>> = Rc::new(Cell::new(None));
        {
            let kind = Rc::clone(&kind);
            let accent = Rc::clone(&accent);
            da.set_draw_func(move |da, cr, w, h| {
                let fg = da.color();
                cr.set_source_rgba(
                    fg.red() as f64,
                    fg.green() as f64,
                    fg.blue() as f64,
                    fg.alpha() as f64,
                );
                let k = kind.get();
                let grid_w = if k == Icon::Chevron { 10.0 } else { 20.0 };
                let _ = cr.save();
                cr.scale(w as f64 / grid_w, h as f64 / 20.0);
                if let Some(c) = accent.get() {
                    // Tool glyph sits slightly higher, with the current ink colour on nib + bar.
                    let _ = cr.save();
                    cr.translate(1.6, 0.0);
                    cr.scale(0.84, 0.84);
                    draw_icon_accented(cr, k, Some(c));
                    let _ = cr.restore();
                    rounded(cr, 3.0, 16.6, 14.0, 2.8, 1.4);
                    cr.set_source_rgba(c.r, c.g, c.b, 1.0);
                    let _ = cr.fill_preserve();
                    cr.set_line_width(0.6);
                    cr.set_source_rgba(
                        fg.red() as f64,
                        fg.green() as f64,
                        fg.blue() as f64,
                        0.28,
                    );
                    let _ = cr.stroke();
                } else {
                    draw_icon(cr, k);
                }
                let _ = cr.restore();
            });
        }
        Self {
            widget: da,
            kind,
            accent,
        }
    }

    pub fn set_icon(&self, kind: Icon) {
        self.kind.set(kind);
        self.widget.queue_draw();
    }

    /// Shows a small colour bar under the glyph (used for the pen and highlighter).
    pub fn set_accent(&self, color: Option<Color>) {
        self.accent.set(color);
        self.widget.queue_draw();
    }
}

/// Convenience: a plain, fixed icon widget.
pub fn icon(kind: Icon) -> gtk::DrawingArea {
    IconView::new(kind).widget
}

/// A button showing only an icon.
pub fn icon_button(kind: Icon, tooltip: &str) -> gtk::Button {
    let b = gtk::Button::new();
    b.set_child(Some(&icon(kind)));
    b.set_tooltip_text(Some(tooltip));
    b
}

/// A button showing an icon followed by a text label.
pub fn icon_label_button(kind: Icon, label: &str) -> gtk::Button {
    let b = gtk::Button::new();
    b.set_child(Some(&icon_label_box(kind, label)));
    b
}

pub fn icon_label_box(kind: Icon, label: &str) -> gtk::Box {
    let row = gtk::Box::new(gtk::Orientation::Horizontal, 7);
    row.set_halign(gtk::Align::Center);
    row.append(&icon(kind));
    let l = gtk::Label::new(Some(label));
    l.set_valign(gtk::Align::Center);
    row.append(&l);
    row
}

fn rounded(cr: &cairo::Context, x: f64, y: f64, w: f64, h: f64, r: f64) {
    let r = r.min(w * 0.5).min(h * 0.5);
    cr.new_sub_path();
    cr.arc(x + w - r, y + r, r, -FRAC_PI_2, 0.0);
    cr.arc(x + w - r, y + h - r, r, 0.0, FRAC_PI_2);
    cr.arc(x + r, y + h - r, r, FRAC_PI_2, PI);
    cr.arc(x + r, y + r, r, PI, PI + FRAC_PI_2);
    cr.close_path();
}

fn poly(cr: &cairo::Context, pts: &[(f64, f64)], close: bool) {
    if let Some(&(x, y)) = pts.first() {
        cr.move_to(x, y);
        for &(px, py) in &pts[1..] {
            cr.line_to(px, py);
        }
        if close {
            cr.close_path();
        }
    }
}

fn dot(cr: &cairo::Context, x: f64, y: f64, r: f64) {
    cr.new_sub_path();
    cr.arc(x, y, r, 0.0, TAU);
}

/// Draws `kind` in the current source colour on a 20 × 20 grid (10 × 20 for the chevron).
pub fn draw_icon(cr: &cairo::Context, kind: Icon) {
    draw_icon_accented(cr, kind, None);
}

fn draw_icon_accented(cr: &cairo::Context, kind: Icon, accent: Option<Color>) {
    cr.set_line_width(1.5);
    cr.set_line_cap(cairo::LineCap::Round);
    cr.set_line_join(cairo::LineJoin::Round);
    cr.new_path();

    match kind {
        Icon::AppLogo => {
            let _ = cr.save();
            // Back subtle tile
            rounded(cr, 4.2, 4.2, 13.6, 13.6, 2.6);
            cr.set_source_rgba(0.86, 0.89, 0.93, 0.95);
            let _ = cr.fill();
            // Front light tile
            rounded(cr, 1.0, 1.0, 13.8, 13.8, 2.6);
            cr.set_source_rgba(0.97, 0.98, 0.99, 1.0);
            let _ = cr.fill_preserve();
            cr.set_line_width(0.6);
            cr.set_source_rgba(0.65, 0.70, 0.78, 0.7);
            let _ = cr.stroke();
            // Red-orange dashed selection corners
            cr.set_source_rgba(0.93, 0.25, 0.08, 1.0);
            cr.set_line_width(1.5);
            poly(cr, &[(3.2, 5.4), (3.2, 3.2), (5.4, 3.2)], false);
            poly(cr, &[(7.8, 3.2), (10.2, 3.2)], false);
            poly(cr, &[(3.2, 7.6), (3.2, 10.2), (5.2, 10.2)], false);
            let _ = cr.stroke();
            // Steel scissor blades
            cr.set_source_rgba(0.55, 0.60, 0.68, 1.0);
            cr.set_line_width(2.0);
            poly(cr, &[(11.4, 4.8), (11.4, 13.4)], false);
            poly(cr, &[(5.2, 10.6), (13.6, 10.6)], false);
            let _ = cr.stroke();
            // Sky-blue finger loops
            cr.set_source_rgba(0.14, 0.62, 0.95, 1.0);
            cr.set_line_width(1.7);
            dot(cr, 16.0, 10.6, 2.1);
            dot(cr, 11.4, 15.8, 2.1);
            let _ = cr.stroke();
            let _ = cr.restore();
        }
        Icon::WinMinimize => {
            poly(cr, &[(5.0, 10.5), (15.0, 10.5)], false);
            let _ = cr.stroke();
        }
        Icon::WinMaximize => {
            rounded(cr, 5.0, 5.0, 10.0, 10.0, 1.5);
            let _ = cr.stroke();
        }
        Icon::WinRestore => {
            rounded(cr, 4.5, 6.8, 8.6, 8.6, 1.3);
            let _ = cr.stroke();
            poly(cr, &[(7.2, 6.8), (7.2, 4.5), (15.5, 4.5), (15.5, 12.8), (13.1, 12.8)], false);
            let _ = cr.stroke();
        }
        Icon::Camera => {
            poly(
                cr,
                &[
                    (3.2, 6.6),
                    (6.6, 6.6),
                    (7.8, 4.4),
                    (12.2, 4.4),
                    (13.4, 6.6),
                    (16.8, 6.6),
                    (16.8, 15.6),
                    (3.2, 15.6),
                ],
                true,
            );
            let _ = cr.stroke();
            dot(cr, 10.0, 11.0, 2.7);
            let _ = cr.stroke();
        }
        Icon::Video => {
            rounded(cr, 3.0, 5.8, 9.6, 8.4, 1.8);
            let _ = cr.stroke();
            poly(cr, &[(12.8, 8.4), (17.0, 6.0), (17.0, 14.0), (12.8, 11.6)], true);
            let _ = cr.stroke();
        }
        Icon::CaptureRect => {
            rounded(cr, 3.2, 4.8, 13.6, 10.4, 2.0);
            cr.set_dash(&[2.1, 2.5], 0.0);
            let _ = cr.stroke();
            cr.set_dash(&[], 0.0);
        }
        Icon::CaptureWindow => {
            rounded(cr, 3.2, 4.2, 13.6, 11.6, 2.2);
            poly(cr, &[(3.4, 7.8), (16.6, 7.8)], false);
            let _ = cr.stroke();
        }
        Icon::CaptureFull => {
            poly(cr, &[(3.8, 7.4), (3.8, 3.8), (7.4, 3.8)], false);
            poly(cr, &[(12.6, 3.8), (16.2, 3.8), (16.2, 7.4)], false);
            poly(cr, &[(16.2, 12.6), (16.2, 16.2), (12.6, 16.2)], false);
            poly(cr, &[(7.4, 16.2), (3.8, 16.2), (3.8, 12.6)], false);
            let _ = cr.stroke();
        }
        Icon::CaptureFreeform => {
            cr.move_to(10.2, 3.6);
            cr.curve_to(14.8, 3.4, 17.4, 6.6, 16.4, 9.8);
            cr.curve_to(15.4, 13.0, 11.6, 12.4, 9.8, 14.6);
            cr.curve_to(8.0, 16.8, 3.6, 16.0, 3.6, 11.4);
            cr.curve_to(3.6, 7.2, 5.8, 3.8, 10.2, 3.6);
            cr.close_path();
            cr.set_dash(&[2.1, 2.5], 0.0);
            let _ = cr.stroke();
            cr.set_dash(&[], 0.0);
        }
        Icon::Shapes => {
            dot(cr, 7.8, 7.8, 4.4);
            let _ = cr.stroke();
            rounded(cr, 8.4, 8.4, 8.2, 8.2, 1.4);
            let _ = cr.stroke();
        }
        Icon::Overflow => {
            poly(cr, &[(5.6, 6.2), (9.4, 10.0), (5.6, 13.8)], false);
            poly(cr, &[(10.6, 6.2), (14.4, 10.0), (10.6, 13.8)], false);
            let _ = cr.stroke();
        }
        Icon::Plus => {
            poly(cr, &[(10.0, 4.5), (10.0, 15.5)], false);
            poly(cr, &[(4.5, 10.0), (15.5, 10.0)], false);
            let _ = cr.stroke();
        }
        Icon::Minus => {
            poly(cr, &[(4.5, 10.0), (15.5, 10.0)], false);
            let _ = cr.stroke();
        }
        Icon::Cursor => {
            poly(
                cr,
                &[
                    (5.5, 3.2),
                    (5.5, 15.2),
                    (8.7, 12.4),
                    (10.9, 17.0),
                    (12.9, 16.0),
                    (10.7, 11.5),
                    (14.9, 11.3),
                ],
                true,
            );
            let _ = cr.stroke();
        }
        Icon::Pen => {
            if let Some(c) = accent {
                let _ = cr.save();
                cr.set_source_rgba(c.r, c.g, c.b, 1.0);
                poly(cr, &[(3.8, 16.2), (4.7, 12.5), (7.5, 15.3)], true);
                let _ = cr.fill();
                let _ = cr.restore();
            }
            poly(
                cr,
                &[(3.8, 16.2), (4.7, 12.5), (13.4, 3.8), (16.2, 6.6), (7.5, 15.3)],
                true,
            );
            poly(cr, &[(11.4, 5.8), (14.2, 8.6)], false);
            let _ = cr.stroke();
        }
        Icon::Highlighter => {
            // Chunky marker: wide barrel, narrow neck, flat chisel tip
            if let Some(c) = accent {
                let _ = cr.save();
                cr.set_source_rgba(c.r, c.g, c.b, 1.0);
                poly(cr, &[(5.4, 12.8), (2.8, 16.6), (6.2, 16.6), (7.2, 14.6)], true);
                let _ = cr.fill();
                let _ = cr.restore();
            } else {
                poly(cr, &[(5.4, 12.8), (2.8, 16.6), (6.2, 16.6), (7.2, 14.6)], true);
                let _ = cr.fill_preserve();
                let _ = cr.stroke();
            }
            poly(
                cr,
                &[(11.0, 2.8), (17.2, 9.0), (12.2, 14.0), (6.0, 7.8)],
                true,
            );
            poly(cr, &[(7.4, 9.2), (4.6, 12.0), (8.0, 15.4), (10.8, 12.6)], false);
            let _ = cr.stroke();
            if accent.is_some() {
                poly(cr, &[(5.4, 12.8), (2.8, 16.6), (6.2, 16.6), (7.2, 14.6)], true);
                let _ = cr.stroke();
            }
        }
        Icon::Eraser => {
            poly(
                cr,
                &[
                    (11.6, 3.6),
                    (16.4, 8.4),
                    (9.4, 15.4),
                    (7.0, 15.4),
                    (3.6, 12.0),
                    (3.6, 11.6),
                ],
                true,
            );
            poly(cr, &[(7.4, 7.8), (12.2, 12.6)], false);
            poly(cr, &[(9.4, 15.4), (16.4, 15.4)], false);
            let _ = cr.stroke();
        }
        Icon::Text => {
            poly(cr, &[(4.8, 6.4), (4.8, 4.6), (15.2, 4.6), (15.2, 6.4)], false);
            poly(cr, &[(10.0, 4.6), (10.0, 15.4)], false);
            poly(cr, &[(7.8, 15.4), (12.2, 15.4)], false);
            let _ = cr.stroke();
        }
        Icon::Arrow => {
            poly(cr, &[(4.8, 15.2), (15.0, 5.0)], false);
            poly(cr, &[(8.2, 5.0), (15.0, 5.0), (15.0, 11.8)], false);
            let _ = cr.stroke();
        }
        Icon::Line => {
            poly(cr, &[(4.6, 15.4), (15.4, 4.6)], false);
            let _ = cr.stroke();
        }
        Icon::Rect => {
            rounded(cr, 3.4, 5.0, 13.2, 10.0, 2.0);
            let _ = cr.stroke();
        }
        Icon::Ellipse => {
            dot(cr, 10.0, 10.0, 6.4);
            let _ = cr.stroke();
        }
        Icon::Step => {
            dot(cr, 10.0, 10.0, 6.6);
            poly(cr, &[(8.6, 8.2), (10.4, 6.9), (10.4, 13.2)], false);
            let _ = cr.stroke();
        }
        Icon::Blur => {
            // Soft "out of focus" dot cluster: big in the middle, fading outwards.
            for (gy, row) in [[0.75, 1.15, 0.75], [1.15, 1.9, 1.15], [0.75, 1.15, 0.75]]
                .iter()
                .enumerate()
            {
                for (gx, r) in row.iter().enumerate() {
                    dot(cr, 4.6 + gx as f64 * 5.4, 4.6 + gy as f64 * 5.4, *r);
                }
            }
            let _ = cr.fill();
        }
        Icon::Pixelate => {
            let cell = 4.3;
            for gy in 0..3 {
                for gx in 0..3 {
                    if (gx + gy) % 2 == 0 {
                        rounded(
                            cr,
                            3.55 + gx as f64 * cell,
                            3.55 + gy as f64 * cell,
                            cell,
                            cell,
                            0.8,
                        );
                    }
                }
            }
            let _ = cr.fill();
            rounded(cr, 3.2, 3.2, 13.6, 13.6, 2.0);
            cr.set_line_width(1.2);
            let _ = cr.stroke();
        }
        Icon::Crop => {
            poly(cr, &[(6.2, 2.8), (6.2, 13.8), (17.2, 13.8)], false);
            poly(cr, &[(2.8, 6.2), (13.8, 6.2), (13.8, 17.2)], false);
            let _ = cr.stroke();
        }
        Icon::Picker => {
            // Glass tube
            poly(
                cr,
                &[(4.0, 16.0), (4.6, 13.2), (10.6, 7.2), (12.8, 9.4), (6.8, 15.4)],
                true,
            );
            // Collar
            poly(cr, &[(9.6, 6.2), (13.8, 10.4)], false);
            let _ = cr.stroke();
            // Bulb
            poly(
                cr,
                &[(11.6, 6.2), (13.9, 3.9), (16.1, 6.1), (13.8, 8.4)],
                true,
            );
            let _ = cr.fill_preserve();
            let _ = cr.stroke();
        }
        Icon::Undo => {
            cr.move_to(5.0, 8.0);
            cr.line_to(11.6, 8.0);
            cr.arc(11.6, 12.0, 4.0, -FRAC_PI_2, FRAC_PI_2);
            cr.line_to(8.2, 16.0);
            poly(cr, &[(8.0, 4.8), (4.8, 8.0), (8.0, 11.2)], false);
            let _ = cr.stroke();
        }
        Icon::Redo => {
            cr.move_to(15.0, 8.0);
            cr.line_to(8.4, 8.0);
            cr.arc_negative(8.4, 12.0, 4.0, -FRAC_PI_2, FRAC_PI_2);
            cr.line_to(11.8, 16.0);
            poly(cr, &[(12.0, 4.8), (15.2, 8.0), (12.0, 11.2)], false);
            let _ = cr.stroke();
        }
        Icon::Copy => {
            rounded(cr, 3.4, 6.6, 9.6, 10.0, 2.0);
            let _ = cr.stroke();
            cr.move_to(7.4, 4.2);
            cr.line_to(14.6, 4.2);
            cr.arc(14.6, 6.2, 2.0, -FRAC_PI_2, 0.0);
            cr.line_to(16.6, 12.6);
            let _ = cr.stroke();
        }
        Icon::Save => {
            // Classic floppy disk (matches Windows Snipping Tool)
            poly(
                cr,
                &[
                    (4.0, 4.0),
                    (13.4, 4.0),
                    (16.0, 6.6),
                    (16.0, 16.0),
                    (4.0, 16.0),
                ],
                true,
            );
            poly(cr, &[(7.0, 4.0), (7.0, 7.6), (12.8, 7.6), (12.8, 4.0)], false);
            poly(cr, &[(11.0, 5.0), (11.0, 6.6)], false);
            poly(cr, &[(6.4, 16.0), (6.4, 11.2), (13.6, 11.2), (13.6, 16.0)], false);
            let _ = cr.stroke();
        }
        Icon::More => {
            dot(cr, 4.8, 10.0, 1.35);
            dot(cr, 10.0, 10.0, 1.35);
            dot(cr, 15.2, 10.0, 1.35);
            let _ = cr.fill();
        }
        Icon::Chevron => {
            cr.set_line_width(1.3);
            poly(cr, &[(2.2, 8.6), (5.0, 11.4), (7.8, 8.6)], false);
            let _ = cr.stroke();
        }
        Icon::Close => {
            poly(cr, &[(5.4, 5.4), (14.6, 14.6)], false);
            poly(cr, &[(14.6, 5.4), (5.4, 14.6)], false);
            let _ = cr.stroke();
        }
        Icon::Check => {
            cr.set_line_width(1.7);
            poly(cr, &[(4.6, 10.6), (8.4, 14.4), (15.4, 6.0)], false);
            let _ = cr.stroke();
        }
        Icon::Trash => {
            poly(cr, &[(4.2, 6.2), (15.8, 6.2)], false);
            poly(cr, &[(8.0, 6.0), (8.0, 4.0), (12.0, 4.0), (12.0, 6.0)], false);
            poly(cr, &[(5.8, 6.4), (6.6, 16.2), (13.4, 16.2), (14.2, 6.4)], false);
            let _ = cr.stroke();
        }
        Icon::Folder => {
            poly(
                cr,
                &[
                    (3.4, 15.6),
                    (3.4, 4.8),
                    (8.2, 4.8),
                    (9.8, 6.8),
                    (16.6, 6.8),
                    (16.6, 15.6),
                ],
                true,
            );
            let _ = cr.stroke();
        }
        Icon::Print => {
            poly(cr, &[(6.2, 7.2), (6.2, 3.6), (13.8, 3.6), (13.8, 7.2)], false);
            poly(
                cr,
                &[
                    (6.2, 13.6),
                    (3.6, 13.6),
                    (3.6, 7.4),
                    (16.4, 7.4),
                    (16.4, 13.6),
                    (13.8, 13.6),
                ],
                false,
            );
            rounded(cr, 6.2, 11.2, 7.6, 5.4, 0.8);
            let _ = cr.stroke();
        }
        Icon::Timer => {
            dot(cr, 10.0, 11.2, 5.8);
            poly(cr, &[(10.0, 11.2), (10.0, 8.0)], false);
            poly(cr, &[(8.2, 3.2), (11.8, 3.2)], false);
            poly(cr, &[(10.0, 3.2), (10.0, 5.2)], false);
            let _ = cr.stroke();
        }
        Icon::Share => {
            poly(cr, &[(10.0, 11.4), (10.0, 3.6)], false);
            poly(cr, &[(6.8, 6.6), (10.0, 3.4), (13.2, 6.6)], false);
            poly(
                cr,
                &[(6.4, 9.4), (4.4, 9.4), (4.4, 16.2), (15.6, 16.2), (15.6, 9.4), (13.6, 9.4)],
                false,
            );
            let _ = cr.stroke();
        }
        Icon::Image => {
            rounded(cr, 3.4, 4.2, 13.2, 11.6, 2.0);
            let _ = cr.stroke();
            dot(cr, 7.2, 7.8, 1.3);
            let _ = cr.fill();
            poly(cr, &[(4.2, 14.6), (8.6, 10.2), (11.6, 13.0), (13.4, 11.2), (16.0, 14.6)], false);
            let _ = cr.stroke();
        }
        Icon::TextScan => {
            poly(cr, &[(3.6, 6.8), (3.6, 3.6), (6.8, 3.6)], false);
            poly(cr, &[(13.2, 3.6), (16.4, 3.6), (16.4, 6.8)], false);
            poly(cr, &[(16.4, 13.2), (16.4, 16.4), (13.2, 16.4)], false);
            poly(cr, &[(6.8, 16.4), (3.6, 16.4), (3.6, 13.2)], false);
            poly(cr, &[(6.4, 7.6), (13.6, 7.6)], false);
            poly(cr, &[(6.4, 10.2), (13.6, 10.2)], false);
            poly(cr, &[(6.4, 12.8), (11.2, 12.8)], false);
            let _ = cr.stroke();
        }
        Icon::Speaker => {
            poly(
                cr,
                &[
                    (3.6, 8.2),
                    (6.6, 8.2),
                    (10.2, 5.2),
                    (10.2, 14.8),
                    (6.6, 11.8),
                    (3.6, 11.8),
                ],
                true,
            );
            let _ = cr.stroke();
            cr.new_sub_path();
            let _ = cr.arc(11.6, 10.0, 2.6, -0.8, 0.8);
            cr.new_sub_path();
            let _ = cr.arc(11.6, 10.0, 4.8, -0.85, 0.85);
            let _ = cr.stroke();
        }
        Icon::Mic => {
            rounded(cr, 7.6, 3.2, 4.8, 8.2, 2.4);
            let _ = cr.stroke();
            cr.new_sub_path();
            let _ = cr.arc(10.0, 9.6, 4.6, 0.1, std::f64::consts::PI - 0.1);
            let _ = cr.stroke();
            poly(cr, &[(10.0, 14.2), (10.0, 17.0), (7.2, 17.0), (12.8, 17.0)], false);
            let _ = cr.stroke();
        }
        Icon::Stop => {
            rounded(cr, 5.0, 5.0, 10.0, 10.0, 2.0);
            let _ = cr.fill();
        }
        Icon::Scissors => {
            dot(cr, 6.2, 13.8, 2.2);
            let _ = cr.stroke();
            dot(cr, 13.8, 13.8, 2.2);
            let _ = cr.stroke();
            poly(cr, &[(7.5, 11.9), (14.4, 3.8)], false);
            poly(cr, &[(12.5, 11.9), (5.6, 3.8)], false);
            let _ = cr.stroke();
        }
        Icon::RecordDot => {
            let _ = cr.save();
            cr.set_source_rgba(0.94, 0.27, 0.27, 1.0);
            dot(cr, 10.0, 10.0, 4.5);
            let _ = cr.fill();
            let _ = cr.restore();
        }
    }
}

/// Crisp horizontal arrow preview (`44 × 20`) scaled smoothly for the Arrow size dropdown.
pub fn arrow_size_preview(width_px: f64) -> gtk::DrawingArea {
    let da = gtk::DrawingArea::new();
    da.set_content_width(44);
    da.set_content_height(20);
    da.set_halign(gtk::Align::Center);
    da.set_valign(gtk::Align::Center);
    da.set_can_target(false);
    da.add_css_class("sv-icon");

    let w = if width_px.is_finite() {
        snipv_core::clamp_safe(
            width_px,
            snipv_core::MIN_ARROW_WIDTH,
            snipv_core::MAX_ARROW_WIDTH,
        )
    } else {
        snipv_core::DEFAULT_ARROW_WIDTH
    };
    let stroke = snipv_core::clamp_safe(0.45 + w * 0.265, 1.2, 7.5);
    let head_len = snipv_core::clamp_safe(4.2 + w * 0.48, 5.2, 16.0);
    let head_half_w = head_len * 0.52;

    da.set_draw_func(move |da, cr, width, height| {
        let fg = da.color();
        cr.set_source_rgba(
            fg.red() as f64,
            fg.green() as f64,
            fg.blue() as f64,
            fg.alpha() as f64,
        );
        cr.save().ok();
        let sx = width as f64 / 44.0;
        let sy = height as f64 / 20.0;
        cr.scale(sx, sy);
        cr.set_line_cap(cairo::LineCap::Round);
        cr.set_line_join(cairo::LineJoin::Round);
        cr.set_line_width(stroke);

        let end_x = 40.0;
        let cy = 10.0;
        let shaft_end_x = end_x - head_len * 0.65;
        cr.move_to(4.0, cy);
        cr.line_to(shaft_end_x, cy);
        let _ = cr.stroke();

        let base_x = end_x - head_len;
        cr.move_to(end_x, cy);
        cr.line_to(base_x, cy - head_half_w);
        cr.line_to(base_x, cy + head_half_w);
        cr.close_path();
        let _ = cr.fill();
        cr.restore().ok();
    });
    da
}
