use gtk::prelude::*;
use gtk::{cairo, gdk, gdk_pixbuf, glib};
use snipv_core::{
    Annotation, Color, RectF, RgbaBuffer, SnipDocument, box_blur_region, pixelate_region,
};
use std::path::Path;

pub const TEXT_PAD_X: f64 = 10.0;
pub const TEXT_PAD_Y: f64 = 6.0;
pub const TEXT_LINE_RATIO: f64 = 1.32;

/// Loads any PNG/JPEG file into a tightly packed RGBA8 buffer via GdkPixbuf.
pub fn load_rgba_from_file(path: &Path) -> Result<RgbaBuffer, String> {
    let pb = gdk_pixbuf::Pixbuf::from_file(path)
        .map_err(|e| format!("Failed to load image {}: {e}", path.display()))?;
    let w = pb.width() as u32;
    let h = pb.height() as u32;
    let ch = pb.n_channels() as usize;
    let stride = pb.rowstride() as usize;
    let bytes = pb.read_pixel_bytes();
    let src = bytes.as_ref();
    let mut out = RgbaBuffer::new_empty(w, h);
    for y in 0..(h as usize) {
        let row_off = y * stride;
        for x in 0..(w as usize) {
            let s = row_off + x * ch;
            let rgba = if ch >= 4 {
                [src[s], src[s + 1], src[s + 2], src[s + 3]]
            } else {
                [src[s], src[s + 1], src[s + 2], 255]
            };
            out.set_pixel(x as u32, y as u32, rgba);
        }
    }
    Ok(out)
}

/// Converts straight RGBA8 pixels into a premultiplied Cairo ARgb32 ImageSurface
/// (little-endian BGRA premultiplied).
pub fn rgba_to_cairo_surface(buf: &RgbaBuffer) -> Result<cairo::ImageSurface, String> {
    if buf.width == 0
        || buf.height == 0
        || buf.width > i32::MAX as u32
        || buf.height > i32::MAX as u32
    {
        return Err(format!("invalid image dimensions: {}x{}", buf.width, buf.height));
    }
    let expected_len = (buf.width as usize)
        .checked_mul(buf.height as usize)
        .and_then(|n| n.checked_mul(4))
        .ok_or_else(|| "image byte size overflow".to_string())?;
    if buf.data.len() < expected_len {
        return Err(format!(
            "truncated image buffer: got {} bytes, expected at least {}",
            buf.data.len(),
            expected_len
        ));
    }
    let w = buf.width as i32;
    let h = buf.height as i32;
    let mut surface = cairo::ImageSurface::create(cairo::Format::ARgb32, w, h)
        .map_err(|e| format!("cairo surface create: {e}"))?;
    {
        let stride = surface.stride() as usize;
        let mut data = surface
            .data()
            .map_err(|e| format!("cairo surface lock: {e}"))?;
        for y in 0..(buf.height as usize) {
            let src_row = y * (buf.width as usize) * 4;
            let dst_row = y * stride;
            for x in 0..(buf.width as usize) {
                let s = src_row + x * 4;
                let d = dst_row + x * 4;
                let r = buf.data[s] as u16;
                let g = buf.data[s + 1] as u16;
                let b = buf.data[s + 2] as u16;
                let a = buf.data[s + 3] as u16;
                let pr = ((r * a + 127) / 255) as u8;
                let pg = ((g * a + 127) / 255) as u8;
                let pb = ((b * a + 127) / 255) as u8;
                data[d] = pb;
                data[d + 1] = pg;
                data[d + 2] = pr;
                data[d + 3] = a as u8;
            }
        }
    }
    surface.mark_dirty();
    Ok(surface)
}

pub fn rgba_to_gdk_texture(buf: &RgbaBuffer) -> gdk::Texture {
    let valid_len = (buf.width as usize)
        .checked_mul(buf.height as usize)
        .and_then(|n| n.checked_mul(4))
        .is_some_and(|n| buf.data.len() >= n);
    if buf.width == 0
        || buf.height == 0
        || buf.width > i32::MAX as u32
        || buf.height > i32::MAX as u32
        || !valid_len
    {
        let fallback = glib::Bytes::from_static(&[0, 0, 0, 0]);
        return gdk::MemoryTexture::new(1, 1, gdk::MemoryFormat::R8g8b8a8, &fallback, 4).into();
    }
    let stride = (buf.width as usize) * 4;
    let bytes = glib::Bytes::from(&buf.data);
    gdk::MemoryTexture::new(
        buf.width as i32,
        buf.height as i32,
        gdk::MemoryFormat::R8g8b8a8,
        &bytes,
        stride,
    )
    .into()
}

pub fn cairo_surface_to_memory_texture(surf: &mut cairo::ImageSurface) -> Option<gdk::Texture> {
    let w = surf.width();
    let h = surf.height();
    let stride = surf.stride().max(0) as usize;
    if w < 1 || h < 1 || stride < (w as usize) * 4 {
        return None;
    }
    surf.flush();
    let data = surf.data().ok()?;
    let bytes = glib::Bytes::from(&*data);
    Some(
        gdk::MemoryTexture::new(w, h, gdk::MemoryFormat::B8g8r8a8Premultiplied, &bytes, stride)
            .upcast(),
    )
}

pub fn buffer_has_transparency(buf: &RgbaBuffer) -> bool {
    buf.data.chunks_exact(4).any(|px| px[3] < 255)
}

pub fn is_light_bg_highlighter(base: Option<&RgbaBuffer>, points: &[(f64, f64)]) -> bool {
    base.is_none_or(|b| average_stroke_luminance(b, points) > 0.45)
}

/// Paints a light-background highlighter using `Operator::Over` (meant for a GSK `Multiply` blend node).
pub fn paint_highlighter_mask(
    cr: &cairo::Context,
    points: &[(f64, f64)],
    color: Color,
    width: f64,
) {
    let _ = cr.save();
    cr.set_line_cap(cairo::LineCap::Round);
    cr.set_line_join(cairo::LineJoin::Round);
    cr.set_line_width(width);
    cr.set_operator(cairo::Operator::Over);
    let rgb = Color::rgb(
        1.0 - (1.0 - color.r) * color.a,
        1.0 - (1.0 - color.g) * color.a,
        1.0 - (1.0 - color.b) * color.a,
    );
    set_color(cr, rgb);
    trace_smooth_stroke(cr, points);
    let _ = cr.stroke();
    let _ = cr.restore();
}

/// Builds a working base buffer with all active Blur/Pixelate annotations baked in.
pub fn bake_redactions(
    base: &RgbaBuffer,
    annotations: &[Annotation],
    preview: Option<&Annotation>,
) -> RgbaBuffer {
    let mut out = base.clone();
    for ann in annotations.iter().chain(preview.into_iter()) {
        match ann {
            Annotation::Blur { rect, radius } => {
                box_blur_region(&mut out, rect.to_rect_i(), *radius);
            }
            Annotation::Pixelate { rect, block_size } => {
                pixelate_region(&mut out, rect.to_rect_i(), *block_size);
            }
            _ => {}
        }
    }
    out
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct BorderStyle {
    pub color: Color,
    pub width: u32,
}

pub fn paint_border(cr: &cairo::Context, w: f64, h: f64, border: BorderStyle) {
    let bw = (border.width as f64).max(1.0);
    if w < bw * 2.0 || h < bw * 2.0 {
        return;
    }
    let _ = cr.save();
    set_color(cr, border.color);
    cr.set_line_width(bw);
    cr.rectangle(bw * 0.5, bw * 0.5, w - bw, h - bw);
    let _ = cr.stroke();
    let _ = cr.restore();
}

/// Renders the full document (base + blur/pixelate + vector ink/shapes/text/steps + optional border)
/// to an offscreen Cairo surface for both clipboard copy and PNG/JPEG export.
pub fn render_document_surface_with_border(
    doc: &SnipDocument,
    preview: Option<&Annotation>,
    border: Option<BorderStyle>,
) -> Result<cairo::ImageSurface, String> {
    let baked = bake_redactions(&doc.base, &doc.annotations, preview);
    let base_surf = rgba_to_cairo_surface(&baked)?;
    let out = cairo::ImageSurface::create(
        cairo::Format::ARgb32,
        doc.width() as i32,
        doc.height() as i32,
    )
    .map_err(|e| format!("create output surface: {e}"))?;
    let cr = cairo::Context::new(&out).map_err(|e| format!("cairo context: {e}"))?;
    cr.set_source_surface(&base_surf, 0.0, 0.0)
        .map_err(|e| format!("set_source_surface: {e}"))?;
    cr.paint().map_err(|e| format!("paint base: {e}"))?;

    for ann in &doc.annotations {
        paint_annotation(&cr, ann, false, Some(&baked))?;
    }
    if let Some(p) = preview {
        paint_annotation(&cr, p, false, Some(&baked))?;
    }
    if let Some(b) = border {
        paint_border(&cr, doc.width() as f64, doc.height() as f64, b);
    }
    drop(cr);
    out.flush();
    Ok(out)
}

/// Renders `doc` to straight RGBA8 bytes (matching `RgbaBuffer`) and encodes to PNG bytes.
pub fn export_document_png_bytes(
    doc: &SnipDocument,
    border: Option<BorderStyle>,
) -> Result<Vec<u8>, String> {
    let mut surf = render_document_surface_with_border(doc, None, border)?;
    let rgba = cairo_surface_to_rgba(&mut surf)?;
    let tex = rgba_to_gdk_texture(&rgba);
    Ok(tex.save_to_png_bytes().to_vec())
}

pub fn save_document_to_file(
    doc: &SnipDocument,
    path: &Path,
    border: Option<BorderStyle>,
) -> Result<(), String> {
    let ext = path
        .extension()
        .and_then(|s| s.to_str())
        .map(|s| s.to_ascii_lowercase())
        .unwrap_or_else(|| "png".to_string());

    let mut surf = render_document_surface_with_border(doc, None, border)?;
    let rgba = cairo_surface_to_rgba(&mut surf)?;
    if ext == "jpg" || ext == "jpeg" {
        let bytes = glib::Bytes::from(&rgba.data);
        let pb = gdk_pixbuf::Pixbuf::from_bytes(
            &bytes,
            gdk_pixbuf::Colorspace::Rgb,
            true,
            8,
            rgba.width as i32,
            rgba.height as i32,
            (rgba.width * 4) as i32,
        );
        pb.savev(path, "jpeg", &[("quality", "95")])
            .map_err(|e| format!("save jpeg: {e}"))?;
    } else {
        let tex = rgba_to_gdk_texture(&rgba);
        tex.save_to_png(path)
            .map_err(|e| format!("save png: {e}"))?;
    }
    Ok(())
}

/// Paints all non-raster annotations onto `cr` in image pixel coordinates.
pub fn paint_annotation(
    cr: &cairo::Context,
    ann: &Annotation,
    selected: bool,
    base: Option<&RgbaBuffer>,
) -> Result<(), String> {
    let _ = cr.save();
    match ann {
        Annotation::Pen { points, color, width } => {
            cr.set_line_cap(cairo::LineCap::Round);
            cr.set_line_join(cairo::LineJoin::Round);
            cr.set_line_width(*width);
            set_color(cr, *color);
            trace_smooth_stroke(cr, points);
            let _ = cr.stroke();
        }
        Annotation::Highlighter { points, color, width } => {
            let light_bg = base.is_none_or(|b| average_stroke_luminance(b, points) > 0.45);
            cr.set_line_cap(cairo::LineCap::Round);
            cr.set_line_join(cairo::LineJoin::Round);
            cr.set_line_width(*width);
            if light_bg {
                cr.set_operator(cairo::Operator::Multiply);
                let rgb = Color::rgb(
                    1.0 - (1.0 - color.r) * color.a,
                    1.0 - (1.0 - color.g) * color.a,
                    1.0 - (1.0 - color.b) * color.a,
                );
                set_color(cr, rgb);
            } else {
                cr.set_operator(cairo::Operator::Over);
                set_color(
                    cr,
                    Color::rgba(color.r, color.g, color.b, color.a.clamp(0.30, 0.38)),
                );
            }
            trace_smooth_stroke(cr, points);
            let _ = cr.stroke();
        }
        Annotation::Line { start, end, color, width } => {
            cr.set_line_cap(cairo::LineCap::Round);
            cr.set_line_width(*width);
            set_color(cr, *color);
            cr.move_to(start.0, start.1);
            cr.line_to(end.0, end.1);
            let _ = cr.stroke();
        }
        Annotation::Arrow { start, end, color, width } => {
            cr.set_line_cap(cairo::LineCap::Round);
            cr.set_line_join(cairo::LineJoin::Round);
            cr.set_line_width(*width);
            set_color(cr, *color);
            let dx = end.0 - start.0;
            let dy = end.1 - start.1;
            let len = (dx * dx + dy * dy).sqrt();
            if len > 1.0 {
                let ux = dx / len;
                let uy = dy / len;
                let head_len = snipv_core::arrow_head_len(*width, len);
                let head_half_w = head_len * 0.52;
                let shaft_end = (end.0 - ux * (head_len * 0.65), end.1 - uy * (head_len * 0.65));
                cr.move_to(start.0, start.1);
                cr.line_to(shaft_end.0, shaft_end.1);
                let _ = cr.stroke();

                let px = -uy;
                let py = ux;
                let base_x = end.0 - ux * head_len;
                let base_y = end.1 - uy * head_len;
                cr.move_to(end.0, end.1);
                cr.line_to(base_x + px * head_half_w, base_y + py * head_half_w);
                cr.line_to(base_x - px * head_half_w, base_y - py * head_half_w);
                cr.close_path();
                let _ = cr.fill();
            }
        }
        Annotation::Rectangle {
            rect,
            color,
            width,
            fill,
            radius,
        } => {
            trace_rounded_rect(cr, rect.x, rect.y, rect.w, rect.h, *radius);
            if let Some(fc) = fill {
                set_color(cr, *fc);
                let _ = cr.fill_preserve();
            }
            cr.set_line_width(*width);
            set_color(cr, *color);
            let _ = cr.stroke();
        }
        Annotation::Ellipse {
            rect,
            color,
            width,
            fill,
        } => {
            if rect.w >= 1.0 && rect.h >= 1.0 {
                let _ = cr.save();
                cr.translate(rect.x + rect.w * 0.5, rect.y + rect.h * 0.5);
                cr.scale(rect.w * 0.5, rect.h * 0.5);
                cr.arc(0.0, 0.0, 1.0, 0.0, std::f64::consts::TAU);
                let _ = cr.restore();
                if let Some(fc) = fill {
                    set_color(cr, *fc);
                    let _ = cr.fill_preserve();
                }
                cr.set_line_width(*width);
                set_color(cr, *color);
                let _ = cr.stroke();
            }
        }
        Annotation::Text {
            pos,
            text,
            color,
            font_size,
            pill_bg,
        } => {
            paint_text(cr, *pos, text, *color, *font_size, *pill_bg);
        }
        Annotation::StepNumber {
            center,
            number,
            color,
            radius,
        } => {
            // Subtle drop shadow
            cr.set_source_rgba(0.0, 0.0, 0.0, 0.32);
            cr.arc(center.0, center.1 + 1.5, *radius + 1.0, 0.0, std::f64::consts::TAU);
            let _ = cr.fill();

            set_color(cr, *color);
            cr.arc(center.0, center.1, *radius, 0.0, std::f64::consts::TAU);
            let _ = cr.fill_preserve();

            cr.set_line_width(2.0);
            cr.set_source_rgba(1.0, 1.0, 1.0, 0.92);
            let _ = cr.stroke();

            cr.select_font_face("Sans", cairo::FontSlant::Normal, cairo::FontWeight::Bold);
            cr.set_font_size(radius * 1.15);
            let label = number.to_string();
            if let Ok(ext) = cr.text_extents(&label) {
                cr.move_to(
                    center.0 - ext.width() * 0.5 - ext.x_bearing(),
                    center.1 - ext.height() * 0.5 - ext.y_bearing(),
                );
                cr.set_source_rgba(1.0, 1.0, 1.0, 1.0);
                let _ = cr.show_text(&label);
            }
        }
        Annotation::Blur { .. } | Annotation::Pixelate { .. } => {
            // Pixels already baked into base; draw subtle outline only if selected.
        }
    }
    let _ = cr.restore();

    if selected {
        let bb = ann.bounding_box();
        let _ = cr.save();
        cr.set_source_rgba(0.23, 0.51, 0.96, 0.95);
        cr.set_line_width(1.5);
        cr.set_dash(&[5.0, 4.0], 0.0);
        cr.rectangle(bb.x - 4.0, bb.y - 4.0, bb.w + 8.0, bb.h + 8.0);
        let _ = cr.stroke();
        let _ = cr.restore();
    }
    Ok(())
}

fn set_color(cr: &cairo::Context, c: Color) {
    cr.set_source_rgba(c.r, c.g, c.b, c.a);
}

/// Measures the visual bounding rectangle of a text layer using Cairo's real `Sans Bold` metrics.
pub fn measure_text_box(
    cr: &cairo::Context,
    pos: (f64, f64),
    text: &str,
    font_size: f64,
) -> RectF {
    let _ = cr.save();
    cr.select_font_face("Sans", cairo::FontSlant::Normal, cairo::FontWeight::Bold);
    cr.set_font_size(font_size);
    let lines: Vec<&str> = text.split('\n').collect();
    let line_h = font_size * TEXT_LINE_RATIO;
    let mut max_w = 0.0f64;
    for l in &lines {
        if let Ok(ext) = cr.text_extents(l) {
            max_w = max_w.max(ext.x_advance());
        }
    }
    let _ = cr.restore();
    let content_w = if text.is_empty() {
        (font_size * 2.2).max(48.0)
    } else {
        max_w.max(font_size * 0.8)
    };
    let content_h = (lines.len().max(1) as f64) * line_h;
    RectF {
        x: pos.0 - TEXT_PAD_X,
        y: pos.1 - TEXT_PAD_Y,
        w: content_w + TEXT_PAD_X * 2.0,
        h: content_h + TEXT_PAD_Y * 2.0,
    }
}

/// Measures a text layer's exact box outside a draw callback via a 1×1 scratch Cairo surface.
pub fn measure_text_box_detached(pos: (f64, f64), text: &str, font_size: f64) -> RectF {
    if let Ok(surf) = cairo::ImageSurface::create(cairo::Format::ARgb32, 1, 1) {
        if let Ok(cr) = cairo::Context::new(&surf) {
            return measure_text_box(&cr, pos, text, font_size);
        }
    }
    let lines = text.split('\n').count().max(1) as f64;
    let max_chars = text
        .split('\n')
        .map(|l| l.chars().count())
        .max()
        .unwrap_or(1) as f64;
    let content_w = if text.is_empty() {
        (font_size * 2.2).max(48.0)
    } else {
        (max_chars * font_size * 0.60).max(font_size * 0.8)
    };
    RectF {
        x: pos.0 - TEXT_PAD_X,
        y: pos.1 - TEXT_PAD_Y,
        w: content_w + TEXT_PAD_X * 2.0,
        h: lines * font_size * TEXT_LINE_RATIO + TEXT_PAD_Y * 2.0,
    }
}

/// Finds the nearest character offset in `text` for an image-space click/drag point.
pub fn text_char_index_at(
    pos: (f64, f64),
    text: &str,
    font_size: f64,
    img_pt: (f64, f64),
) -> usize {
    if text.is_empty() {
        return 0;
    }
    let lines: Vec<&str> = text.split('\n').collect();
    let line_h = (font_size * TEXT_LINE_RATIO).max(1.0);
    let line_idx = (((img_pt.1 - pos.1) / line_h).floor() as isize)
        .clamp(0, lines.len().saturating_sub(1) as isize) as usize;

    let mut line_start_char = 0usize;
    for l in &lines[..line_idx] {
        line_start_char += l.chars().count() + 1;
    }
    let target_line = lines[line_idx];
    let target_chars: Vec<char> = target_line.chars().collect();
    if target_chars.is_empty() {
        return line_start_char;
    }

    if let Ok(surf) = cairo::ImageSurface::create(cairo::Format::ARgb32, 1, 1) {
        if let Ok(cr) = cairo::Context::new(&surf) {
            cr.select_font_face("Sans", cairo::FontSlant::Normal, cairo::FontWeight::Bold);
            cr.set_font_size(font_size);
            let mut best_k = 0usize;
            let mut best_dist = f64::INFINITY;
            let mut prefix = String::new();
            for k in 0..=target_chars.len() {
                if k > 0 {
                    prefix.push(target_chars[k - 1]);
                }
                let adv = if k == 0 {
                    0.0
                } else {
                    cr.text_extents(&prefix)
                        .map(|e| e.x_advance())
                        .unwrap_or((k as f64) * font_size * 0.56)
                };
                let d = (pos.0 + adv - img_pt.0).abs();
                if d < best_dist {
                    best_dist = d;
                    best_k = k;
                }
            }
            return line_start_char + best_k;
        }
    }

    let approx = ((img_pt.0 - pos.0) / (font_size * 0.56)).round().max(0.0) as usize;
    line_start_char + approx.min(target_chars.len())
}

/// Returns `(start, end)` character bounds of the word (or whitespace run) at `char_idx`.
pub fn word_bounds_at(text: &str, char_idx: usize) -> (usize, usize) {
    let chars: Vec<char> = text.chars().collect();
    if chars.is_empty() {
        return (0, 0);
    }
    let idx = char_idx.min(chars.len() - 1);
    let is_word = |c: char| !c.is_whitespace();
    let target_kind = is_word(chars[idx]);
    let mut start = idx;
    while start > 0 && is_word(chars[start - 1]) == target_kind {
        start -= 1;
    }
    let mut end = idx + 1;
    while end < chars.len() && is_word(chars[end]) == target_kind {
        end += 1;
    }
    (start, end)
}

/// Renders text directly on the picture (or inside an optional badge if `pill_bg` is true).
/// Shared between live on-canvas typing and committed `Annotation::Text` so there is zero jump.
pub fn paint_text(
    cr: &cairo::Context,
    pos: (f64, f64),
    text: &str,
    color: Color,
    font_size: f64,
    pill_bg: bool,
) {
    if text.is_empty() {
        return;
    }
    let _ = cr.save();
    cr.select_font_face("Sans", cairo::FontSlant::Normal, cairo::FontWeight::Bold);
    cr.set_font_size(font_size);
    let lines: Vec<&str> = text.split('\n').collect();
    let line_h = font_size * TEXT_LINE_RATIO;
    let mut max_w = 0.0f64;
    for l in &lines {
        if let Ok(ext) = cr.text_extents(l) {
            max_w = max_w.max(ext.x_advance());
        }
    }
    let total_h = (lines.len().max(1) as f64) * line_h;
    let lum = 0.299 * color.r + 0.587 * color.g + 0.114 * color.b;
    if pill_bg {
        let pad_x = TEXT_PAD_X;
        let pad_y = TEXT_PAD_Y;
        let bg = if lum > 0.55 {
            Color::rgba(0.05, 0.07, 0.11, 0.78)
        } else {
            Color::rgba(1.0, 1.0, 1.0, 0.88)
        };
        trace_rounded_rect(
            cr,
            pos.0 - pad_x,
            pos.1 - pad_y,
            max_w + pad_x * 2.0,
            total_h + pad_y * 2.0,
            8.0,
        );
        set_color(cr, bg);
        let _ = cr.fill();
    } else {
        // Subtle shadow keeps plain writing sharp against any background without adding a box.
        let shadow = if lum < 0.22 {
            Color::rgba(1.0, 1.0, 1.0, 0.35)
        } else {
            Color::rgba(0.0, 0.0, 0.0, 0.42)
        };
        set_color(cr, shadow);
        for (i, line) in lines.iter().enumerate() {
            if !line.is_empty() {
                cr.move_to(pos.0, pos.1 + font_size + (i as f64) * line_h + 1.4);
                let _ = cr.show_text(line);
            }
        }
    }
    set_color(cr, color);
    for (i, line) in lines.iter().enumerate() {
        if !line.is_empty() {
            cr.move_to(pos.0, pos.1 + font_size + (i as f64) * line_h);
            let _ = cr.show_text(line);
        }
    }
    let _ = cr.restore();
}

fn average_stroke_luminance(buf: &RgbaBuffer, pts: &[(f64, f64)]) -> f64 {
    if pts.is_empty() || buf.is_empty() {
        return 1.0;
    }
    let step = (pts.len() / 16).max(1);
    let mut sum = 0.0;
    let mut count = 0usize;
    for &(px, py) in pts.iter().step_by(step) {
        let x = (px.round() as i32).clamp(0, buf.width as i32 - 1) as u32;
        let y = (py.round() as i32).clamp(0, buf.height as i32 - 1) as u32;
        let [r, g, b, _] = buf.pixel(x, y);
        sum += (0.299 * (r as f64) + 0.587 * (g as f64) + 0.114 * (b as f64)) / 255.0;
        count += 1;
    }
    if count == 0 { 1.0 } else { sum / count as f64 }
}

fn trace_smooth_stroke(cr: &cairo::Context, pts: &[(f64, f64)]) {
    if pts.is_empty() {
        return;
    }
    if pts.len() == 1 {
        cr.move_to(pts[0].0, pts[0].1);
        cr.line_to(pts[0].0 + 0.1, pts[0].1 + 0.1);
        return;
    }
    cr.move_to(pts[0].0, pts[0].1);
    for i in 1..pts.len() - 1 {
        let mid_x = (pts[i].0 + pts[i + 1].0) * 0.5;
        let mid_y = (pts[i].1 + pts[i + 1].1) * 0.5;
        cr.curve_to(pts[i].0, pts[i].1, pts[i].0, pts[i].1, mid_x, mid_y);
    }
    let last = pts[pts.len() - 1];
    cr.line_to(last.0, last.1);
}

pub fn trace_rounded_rect(
    cr: &cairo::Context,
    x: f64,
    y: f64,
    w: f64,
    h: f64,
    radius: f64,
) {
    if !x.is_finite() || !y.is_finite() || !w.is_finite() || !h.is_finite() || w <= 0.0 || h <= 0.0
    {
        return;
    }
    let max_r = (w.min(h) * 0.5).max(0.0);
    let r = if radius.is_finite() {
        radius.clamp(0.0, max_r)
    } else {
        0.0
    };
    if r <= 0.1 {
        cr.rectangle(x, y, w, h);
        return;
    }
    let deg = std::f64::consts::PI / 180.0;
    cr.new_sub_path();
    cr.arc(x + w - r, y + r, r, -90.0 * deg, 0.0);
    cr.arc(x + w - r, y + h - r, r, 0.0, 90.0 * deg);
    cr.arc(x + r, y + h - r, r, 90.0 * deg, 180.0 * deg);
    cr.arc(x + r, y + r, r, 180.0 * deg, 270.0 * deg);
    cr.close_path();
}

/// Generates a crisp synthetic desktop screenshot for headless visual verification (`--render-preview`)
/// and unit/render testing.
pub fn generate_sample_desktop_rgba(w: u32, h: u32, is_dark: bool) -> RgbaBuffer {
    let mut surf = cairo::ImageSurface::create(cairo::Format::ARgb32, w as i32, h as i32)
        .expect("sample surface");
    let cr = cairo::Context::new(&surf).expect("sample context");

    // Wallpaper gradient
    let pat = cairo::LinearGradient::new(0.0, 0.0, w as f64, h as f64);
    if is_dark {
        pat.add_color_stop_rgb(0.0, 0.06, 0.09, 0.16);
        pat.add_color_stop_rgb(0.55, 0.11, 0.15, 0.28);
        pat.add_color_stop_rgb(1.0, 0.04, 0.06, 0.11);
    } else {
        pat.add_color_stop_rgb(0.0, 0.85, 0.91, 0.99);
        pat.add_color_stop_rgb(1.0, 0.92, 0.95, 0.99);
    }
    let _ = cr.set_source(&pat);
    let _ = cr.paint();

    // Sample app window card inside the screenshot
    let wx = (w as f64) * 0.10;
    let wy = (h as f64) * 0.12;
    let ww = (w as f64) * 0.80;
    let wh = (h as f64) * 0.76;
    trace_rounded_rect(&cr, wx, wy, ww, wh, 14.0);
    if is_dark {
        cr.set_source_rgba(0.11, 0.13, 0.18, 0.96);
    } else {
        cr.set_source_rgba(1.0, 1.0, 1.0, 0.97);
    }
    let _ = cr.fill_preserve();
    cr.set_line_width(1.5);
    cr.set_source_rgba(0.5, 0.55, 0.65, 0.35);
    let _ = cr.stroke();

    // Titlebar dots + text
    for (i, (r, g, b)) in [(0.94, 0.33, 0.31), (0.96, 0.75, 0.26), (0.24, 0.78, 0.42)]
        .into_iter()
        .enumerate()
    {
        cr.set_source_rgb(r, g, b);
        cr.arc(wx + 24.0 + (i as f64) * 18.0, wy + 22.0, 5.5, 0.0, std::f64::consts::TAU);
        let _ = cr.fill();
    }

    cr.select_font_face("Sans", cairo::FontSlant::Normal, cairo::FontWeight::Bold);
    cr.set_font_size(22.0);
    if is_dark {
        cr.set_source_rgb(0.95, 0.96, 0.98);
    } else {
        cr.set_source_rgb(0.08, 0.11, 0.18);
    }
    cr.move_to(wx + 32.0, wy + 78.0);
    let _ = cr.show_text("Quarterly Release Notes — Stue-PC");

    cr.select_font_face("Sans", cairo::FontSlant::Normal, cairo::FontWeight::Normal);
    cr.set_font_size(15.0);
    if is_dark {
        cr.set_source_rgb(0.80, 0.84, 0.90);
    } else {
        cr.set_source_rgb(0.22, 0.27, 0.36);
    }
    let sample_lines = [
        "• Highlighted text stays crisp and easy to read.",
        "• Secret code: SNIPV-4821-9034 (blurred below)",
        "• Crop updates the active photo while keeping ink intact.",
    ];
    for (idx, line) in sample_lines.iter().enumerate() {
        cr.move_to(wx + 32.0, wy + 122.0 + (idx as f64) * 26.0);
        let _ = cr.show_text(line);
    }

    drop(cr);
    surf.flush();
    cairo_surface_to_rgba(&mut surf).expect("sample surface rgba")
}

/// Shown instead of a screenshot when the desktop bridge is not loaded yet (first install,
/// before logging out and in). It is never copied or saved, so no fake picture ends up in
/// the clipboard or the Screenshots folder.
pub fn generate_setup_notice_rgba(is_dark: bool) -> RgbaBuffer {
    let (w, h) = (860, 360);
    let mut surf =
        cairo::ImageSurface::create(cairo::Format::ARgb32, w, h).expect("notice surface");
    let cr = cairo::Context::new(&surf).expect("notice context");
    let (bg, fg, muted) = if is_dark {
        ((0.13, 0.14, 0.17), (0.94, 0.95, 0.97), (0.66, 0.69, 0.75))
    } else {
        ((0.97, 0.98, 0.99), (0.10, 0.12, 0.16), (0.38, 0.42, 0.48))
    };
    cr.set_source_rgb(bg.0, bg.1, bg.2);
    let _ = cr.paint();

    cr.select_font_face("Sans", cairo::FontSlant::Normal, cairo::FontWeight::Bold);
    cr.set_font_size(26.0);
    cr.set_source_rgb(fg.0, fg.1, fg.2);
    cr.move_to(56.0, 120.0);
    let _ = cr.show_text("One step left: log out and back in");

    cr.select_font_face("Sans", cairo::FontSlant::Normal, cairo::FontWeight::Normal);
    cr.set_font_size(17.0);
    cr.set_source_rgb(muted.0, muted.1, muted.2);
    for (i, line) in [
        "Snippit could not grab the screen because its desktop helper is not running yet.",
        "It starts by itself the next time you log in. After that, Win + Shift + S",
        "freezes the screen instantly and lets you pick what to capture.",
        "",
        "Until then you can still open any picture here with Ctrl + O.",
    ]
    .iter()
    .enumerate()
    {
        cr.move_to(56.0, 166.0 + i as f64 * 28.0);
        let _ = cr.show_text(line);
    }
    drop(cr);
    surf.flush();
    cairo_surface_to_rgba(&mut surf).expect("notice surface rgba")
}

pub fn cairo_surface_to_rgba(surf: &mut cairo::ImageSurface) -> Result<RgbaBuffer, String> {
    let w = surf.width() as u32;
    let h = surf.height() as u32;
    let stride = surf.stride() as usize;
    let data = surf.data().map_err(|e| format!("surface data: {e}"))?;
    let mut out = RgbaBuffer::new_empty(w, h);
    for y in 0..(h as usize) {
        let row = y * stride;
        for x in 0..(w as usize) {
            let s = row + x * 4;
            let b = data[s] as u16;
            let g = data[s + 1] as u16;
            let r = data[s + 2] as u16;
            let a = data[s + 3] as u16;
            let rgba = if a == 0 {
                [0, 0, 0, 0]
            } else if a == 255 {
                [r as u8, g as u8, b as u8, 255]
            } else {
                [
                    ((r * 255) / a).min(255) as u8,
                    ((g * 255) / a).min(255) as u8,
                    ((b * 255) / a).min(255) as u8,
                    a as u8,
                ]
            };
            out.set_pixel(x as u32, y as u32, rgba);
        }
    }
    Ok(out)
}
