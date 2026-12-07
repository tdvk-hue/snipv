use crate::render::{
    BorderStyle, TEXT_PAD_X, TEXT_PAD_Y, bake_redactions, buffer_has_transparency,
    cairo_surface_to_memory_texture, is_light_bg_highlighter, measure_text_box_detached,
    paint_annotation, paint_border, paint_highlighter_mask, paint_text, rgba_to_cairo_surface,
    rgba_to_gdk_texture, text_char_index_at, trace_rounded_rect, word_bounds_at,
};
use gtk::prelude::*;
use gtk::subclass::prelude::*;
use gtk::{cairo, gdk, glib, graphene, gsk};
use snipv_core::{
    Annotation, Color, CropHandle, EditorSession, OcrDocument, RectF, RectI, RgbaBuffer,
    SnipDocument, ToolKind, ViewportTransform, box_blur_region, clamp_safe, crop_rgba, format_hex,
    hit_test_crop_handle, pixelate_region, resample_rgba_lanczos3, sample_pixel, tool_edits_shapes,
};
use std::cell::{Cell, OnceCell, RefCell};
use std::rc::Rc;
use std::sync::mpsc;
use std::time::{Duration, Instant};

pub const CANVAS_PADDING: f64 = 0.0;
/// Never auto-upscale screenshots past 100 % native display pixels when enlarging the window.
pub const FILL_MAX_UPSCALE: f64 = 1.0;
const HANDLE_GRAB_PX: f64 = 11.0;
const OVERLAY_PAD_PX: f64 = 24.0;

#[derive(Clone)]
enum HoverOverlayState {
    Hidden,
    PenTip {
        cx: f64,
        cy: f64,
        radius: f64,
        color: Color,
        alpha: f64,
    },
    Loupe {
        r: u8,
        g: u8,
        b: u8,
        hex: String,
    },
}

mod imp {
    use super::*;

    #[derive(Default)]
    pub struct LanczosScheduler {
        pub epoch: u64,
        pub last_req_at: Option<Instant>,
        pub desired_key: Option<ScaledBaseKey>,
        pub debounce_source: Option<glib::SourceId>,
        pub inflight_key: Option<ScaledBaseKey>,
    }

    #[derive(Default)]
    pub enum ViewAnim {
        #[default]
        None,
        Spring {
            tick_id: Option<gtk::TickCallbackId>,
        },
        Inertia {
            tick_id: Option<gtk::TickCallbackId>,
        },
    }

    #[derive(Default)]
    pub struct ViewAnimState {
        pub epoch: u64,
        pub kind: ViewAnim,
    }

    #[derive(Default)]
    pub struct CanvasView {
        pub state: OnceCell<Rc<RefCell<CanvasState>>>,
        pub on_resize: OnceCell<Rc<dyn Fn()>>,
        last_alloc: Cell<(i32, i32)>,
        pub lanczos: RefCell<LanczosScheduler>,
        pub anim: RefCell<ViewAnimState>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for CanvasView {
        const NAME: &'static str = "SnipvCanvasView";
        type Type = super::CanvasView;
        type ParentType = gtk::Widget;
    }

    impl ObjectImpl for CanvasView {
        fn dispose(&self) {
            if let Some(src) = self.lanczos.borrow_mut().debounce_source.take() {
                src.remove();
            }
            let prev = std::mem::take(&mut self.anim.borrow_mut().kind);
            match prev {
                ViewAnim::Spring { tick_id: Some(id) }
                | ViewAnim::Inertia { tick_id: Some(id) } => id.remove(),
                _ => {}
            }
        }
    }

    impl WidgetImpl for CanvasView {
        fn snapshot(&self, snapshot: &gtk::Snapshot) {
            let obj = self.obj();
            let w = obj.width() as f64;
            let h = obj.height() as f64;
            if w < 1.0 || h < 1.0 {
                return;
            }
            let Some(st) = self.state.get() else {
                return;
            };
            let ds = obj
                .native()
                .and_then(|n| n.surface())
                .map(|surf| surf.scale())
                .unwrap_or(1.0);
            let surf_origin = obj
                .native()
                .and_then(|native| {
                    let (tx, ty) = native.surface_transform();
                    obj.compute_point(&native, &graphene::Point::zero())
                        .map(|p| (p.x() as f64 + tx, p.y() as f64 + ty))
                })
                .unwrap_or((0.0, 0.0));
            if let Ok(mut s) = st.try_borrow_mut() {
                s.device_scale = ds;
            }
            let pending = {
                let s = st.borrow();
                snapshot_canvas(snapshot, &s, w, h, surf_origin)
            };
            if let Some((key, baked)) = pending {
                obj.schedule_lanczos(key, baked, st);
            }
        }

        fn size_allocate(&self, width: i32, height: i32, baseline: i32) {
            self.parent_size_allocate(width, height, baseline);
            let prev = self.last_alloc.replace((width, height));
            if prev != (width, height) {
                if width > 0 && height > 0 {
                    if let Some(st) = self.state.get() {
                        if let Ok(mut s) = st.try_borrow_mut() {
                            if s.pan != (0.0, 0.0) {
                                s.clamp_pan(width as f64, height as f64);
                            }
                        }
                    }
                }
                if let Some(cb) = self.on_resize.get() {
                    let cb = Rc::clone(cb);
                    glib::idle_add_local_once(move || cb());
                }
            }
        }
    }
}

glib::wrapper! {
    pub struct CanvasView(ObjectSubclass<imp::CanvasView>)
        @extends gtk::Widget,
        @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget;
}

impl CanvasView {
    pub fn new(state: Rc<RefCell<CanvasState>>, on_resize: Rc<dyn Fn()>) -> Self {
        let obj: Self = glib::Object::new();
        let imp = obj.imp();
        let _ = imp.state.set(state);
        let _ = imp.on_resize.set(on_resize);
        obj.set_hexpand(true);
        obj.set_vexpand(true);
        obj.set_focusable(true);
        obj.set_cursor_from_name(Some("crosshair"));
        obj
    }

    fn schedule_lanczos(
        &self,
        key: ScaledBaseKey,
        baked: Rc<RgbaBuffer>,
        st: &Rc<RefCell<CanvasState>>,
    ) {
        let mut sched = self.imp().lanczos.borrow_mut();
        if sched.inflight_key.as_ref() == Some(&key) || sched.desired_key.as_ref() == Some(&key) {
            return;
        }
        sched.epoch = sched.epoch.wrapping_add(1);
        let epoch = sched.epoch;
        sched.desired_key = Some(key.clone());
        if let Some(src) = sched.debounce_source.take() {
            src.remove();
        }
        let rapid_resize = sched
            .last_req_at
            .is_some_and(|t| t.elapsed() < Duration::from_millis(120));
        sched.last_req_at = Some(Instant::now());
        if rapid_resize {
            let weak = self.downgrade();
            let st_c = Rc::clone(st);
            let id = glib::timeout_add_local_once(Duration::from_millis(45), move || {
                if let Some(view) = weak.upgrade() {
                    view.imp().lanczos.borrow_mut().debounce_source = None;
                    view.spawn_lanczos_worker(key, baked, &st_c, epoch);
                }
            });
            sched.debounce_source = Some(id);
        } else {
            drop(sched);
            self.spawn_lanczos_worker(key, baked, st, epoch);
        }
    }

    fn spawn_lanczos_worker(
        &self,
        key: ScaledBaseKey,
        baked: Rc<RgbaBuffer>,
        st: &Rc<RefCell<CanvasState>>,
        epoch: u64,
    ) {
        {
            let mut sched = self.imp().lanczos.borrow_mut();
            if sched.epoch != epoch {
                return;
            }
            sched.inflight_key = Some(key.clone());
        }
        let buf_for_worker = (*baked).clone();
        let (tx, rx) = mpsc::channel::<Option<RgbaBuffer>>();
        let dw = key.dev_w;
        let dh = key.dev_h;
        std::thread::spawn(move || {
            let _ = tx.send(resample_rgba_lanczos3(&buf_for_worker, dw, dh));
        });

        let weak = self.downgrade();
        let st_c = Rc::clone(st);
        glib::timeout_add_local(Duration::from_millis(12), move || match rx.try_recv() {
            Ok(res) => {
                if let Some(view) = weak.upgrade() {
                    let is_current = {
                        let mut sched = view.imp().lanczos.borrow_mut();
                        if sched.inflight_key.as_ref() == Some(&key) {
                            sched.inflight_key = None;
                        }
                        if sched.desired_key.as_ref() == Some(&key) {
                            sched.desired_key = None;
                        }
                        sched.epoch == epoch
                    };
                    if is_current {
                        if let Some(buf) = res {
                            let still_matches =
                                st_c.borrow().session.doc.base_rev() == key.base_rev;
                            if still_matches {
                                let tex = rgba_to_gdk_texture(&buf);
                                *st_c.borrow().scaled_base_cache.borrow_mut() = Some(
                                    ScaledBaseCache {
                                        key: key.clone(),
                                        texture: tex,
                                    },
                                );
                                view.queue_draw();
                            }
                        }
                    }
                }
                glib::ControlFlow::Break
            }
            Err(mpsc::TryRecvError::Empty) => glib::ControlFlow::Continue,
            Err(mpsc::TryRecvError::Disconnected) => {
                if let Some(view) = weak.upgrade() {
                    let mut sched = view.imp().lanczos.borrow_mut();
                    if sched.inflight_key.as_ref() == Some(&key) {
                        sched.inflight_key = None;
                    }
                }
                glib::ControlFlow::Break
            }
        });
    }

    pub fn cancel_view_anim(&self, st: &Rc<RefCell<CanvasState>>) {
        let mut anim = self.imp().anim.borrow_mut();
        anim.epoch = anim.epoch.wrapping_add(1);
        match std::mem::take(&mut anim.kind) {
            imp::ViewAnim::Spring { tick_id: Some(id) }
            | imp::ViewAnim::Inertia { tick_id: Some(id) } => id.remove(),
            _ => {}
        }
        if let Ok(mut s) = st.try_borrow_mut() {
            s.is_animating_view = false;
        }
    }

    pub fn start_spring_snapback(
        &self,
        st: &Rc<RefCell<CanvasState>>,
        on_done_state: Rc<dyn Fn(bool)>,
        target_zoom: f64,
        target_pan: (f64, f64),
    ) {
        self.cancel_view_anim(st);
        let (start_zoom, start_pan) = {
            let mut s = st.borrow_mut();
            s.is_animating_view = true;
            (s.zoom.max(1e-4), s.pan)
        };
        let target_zoom = target_zoom.max(1e-4);
        let ratio = target_zoom / start_zoom;

        let epoch = {
            let mut anim = self.imp().anim.borrow_mut();
            anim.epoch = anim.epoch.wrapping_add(1);
            anim.epoch
        };

        let st_c = Rc::clone(st);
        let start_us: Cell<Option<i64>> = Cell::new(None);
        const DURATION_US: f64 = 220_000.0;

        let tick_id = self.add_tick_callback(move |view, clock| {
            if !st_c.borrow().is_animating_view || view.imp().anim.borrow().epoch != epoch {
                return glib::ControlFlow::Break;
            }
            let now = clock.frame_time();
            let t0 = match start_us.get() {
                Some(t0) => t0,
                None => {
                    start_us.set(Some(now));
                    now
                }
            };
            let t = ((now - t0).max(0) as f64 / DURATION_US).clamp(0.0, 1.0);
            // Ease-out quartic curve for natural Apple-like settle with zero bounce oscillation
            let eased = 1.0 - (1.0 - t).powi(4);

            {
                let mut s = st_c.borrow_mut();
                if t >= 1.0 {
                    s.zoom = target_zoom;
                    s.pan = target_pan;
                    s.is_animating_view = false;
                } else {
                    s.zoom = start_zoom * ratio.powf(eased);
                    s.pan = (
                        start_pan.0 + (target_pan.0 - start_pan.0) * eased,
                        start_pan.1 + (target_pan.1 - start_pan.1) * eased,
                    );
                }
            }
            view.queue_draw();
            on_done_state(false);

            if t >= 1.0 {
                let mut anim = view.imp().anim.borrow_mut();
                if anim.epoch == epoch {
                    anim.kind = imp::ViewAnim::None;
                }
                glib::ControlFlow::Break
            } else {
                glib::ControlFlow::Continue
            }
        });

        let mut anim = self.imp().anim.borrow_mut();
        if anim.epoch == epoch {
            anim.kind = imp::ViewAnim::Spring {
                tick_id: Some(tick_id),
            };
        } else {
            tick_id.remove();
        }
    }

    pub fn start_pan_inertia(&self, st: &Rc<RefCell<CanvasState>>, vx: f64, vy: f64) {
        self.cancel_view_anim(st);
        st.borrow_mut().is_animating_view = true;

        let epoch = {
            let mut anim = self.imp().anim.borrow_mut();
            anim.epoch = anim.epoch.wrapping_add(1);
            anim.epoch
        };

        let st_c = Rc::clone(st);
        let last_us: Cell<Option<i64>> = Cell::new(None);
        let vel: Cell<(f64, f64)> = Cell::new((vx, vy));

        let tick_id = self.add_tick_callback(move |view, clock| {
            if !st_c.borrow().is_animating_view || view.imp().anim.borrow().epoch != epoch {
                return glib::ControlFlow::Break;
            }
            let now = clock.frame_time();
            let prev = last_us.replace(Some(now)).unwrap_or(now);
            let dt = ((now - prev).max(0) as f64 / 1_000_000.0).min(0.05);

            let w = view.width().max(1) as f64;
            let h = view.height().max(1) as f64;
            let (mut cvx, mut cvy) = vel.get();
            let done = {
                let mut s = st_c.borrow_mut();
                let (max_px, max_py) = s.pan_limits(w, h);
                if max_px <= 0.5 && max_py <= 0.5 {
                    s.is_animating_view = false;
                    true
                } else {
                    let prev_pan = s.pan;
                    s.pan.0 += cvx * dt;
                    s.pan.1 += cvy * dt;
                    s.clamp_pan(w, h);
                    // Zero velocity along an axis that reaches a boundary wall
                    if (s.pan.0 - prev_pan.0).abs() < 0.01 && s.pan.0.abs() >= max_px - 0.5 {
                        cvx = 0.0;
                    }
                    if (s.pan.1 - prev_pan.1).abs() < 0.01 && s.pan.1.abs() >= max_py - 0.5 {
                        cvy = 0.0;
                    }
                    let decay = (-5.5 * dt).exp();
                    cvx *= decay;
                    cvy *= decay;
                    vel.set((cvx, cvy));
                    if cvx.hypot(cvy) < 12.0 {
                        s.is_animating_view = false;
                        true
                    } else {
                        false
                    }
                }
            };

            view.queue_draw();

            if done {
                let mut anim = view.imp().anim.borrow_mut();
                if anim.epoch == epoch {
                    anim.kind = imp::ViewAnim::None;
                }
                glib::ControlFlow::Break
            } else {
                glib::ControlFlow::Continue
            }
        });

        let mut anim = self.imp().anim.borrow_mut();
        if anim.epoch == epoch {
            anim.kind = imp::ViewAnim::Inertia {
                tick_id: Some(tick_id),
            };
        } else {
            tick_id.remove();
        }
    }
}

#[derive(Debug, Clone)]
pub struct OcrOverlayState {
    pub doc: OcrDocument,
    pub selected: Vec<usize>,
    pub drag_origin: Option<(f64, f64)>,
    pub drag_rect: Option<RectF>,
}

impl OcrOverlayState {
    pub fn new(doc: OcrDocument) -> Self {
        Self {
            doc,
            selected: Vec::new(),
            drag_origin: None,
            drag_rect: None,
        }
    }

    pub fn selected_text(&self) -> String {
        self.doc.text_for_indices(&self.selected)
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum TextEditTarget {
    New,
    Edit(usize),
}

pub struct ActiveTextEdit {
    pub target: TextEditTarget,
    pub pos: (f64, f64),
    pub color: Color,
    pub font_size: f64,
    pub pill_bg: bool,
    pub text: String,
    pub cursor_char: usize,
    pub selection: Option<(usize, usize)>,
    pub caret_visible: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum TextBoxZone {
    Outside,
    Inside,
    Border,
    Corner(usize),
}

#[derive(Clone, Copy)]
enum TextBoxDrag {
    None,
    Moving {
        start_img_pt: (f64, f64),
        start_pos: (f64, f64),
    },
    Resizing {
        corner: usize,
        start_frame: RectF,
        start_font_size: f64,
    },
    Selecting {
        anchor_char: usize,
    },
    SelectResizingText {
        idx: usize,
        corner: usize,
        start_frame: RectF,
        start_font_size: f64,
        pushed_undo: bool,
    },
}

pub struct CanvasState {
    pub session: EditorSession,
    pub zoom: f64,
    pub pan: (f64, f64),
    pub is_animating_view: bool,
    pub hover_img_pt: Option<(f64, f64)>,
    pub border: Option<BorderStyle>,
    pub ocr: Option<OcrOverlayState>,
    pub active_text: Option<ActiveTextEdit>,
    pub pending_text_pt: Option<(f64, f64)>,
    hovered_text_idx: Option<usize>,
    hovered_shape_idx: Option<usize>,
    text_drag: TextBoxDrag,
    /// Physical pixels per logical pixel (1.25 on a display scaled to 125 %).
    pub device_scale: f64,
    /// Screenshot with blur/pixelate applied, kept between redraws so drawing stays smooth
    /// even on a 4K capture.
    bake_cache: RefCell<Option<BakeCache>>,
    /// Cached GPU textures of committed annotations & borders (rebuilt only when ink changes).
    ann_cache: RefCell<Option<AnnLayerCache>>,
    /// Sharp Lanczos-3 downscaled photo cache for non-1:1 window sizes.
    scaled_base_cache: RefCell<Option<ScaledBaseCache>>,
    /// Cached viewport-sized Cairo frame (used by CPU fallback & release 4K frame-time guardrail).
    #[cfg(test)]
    vp_cairo_cache: RefCell<Option<ViewportCairoCache>>,
}

/// One blur/pixelate area: (is_pixelate, x, y, w, h, strength).
type RedactionKey = (bool, i32, i32, i32, i32, u32);

struct BakeCache {
    base_rev: u64,
    exclude_idx: Option<usize>,
    redactions: Vec<RedactionKey>,
    has_transparency: bool,
    baked: Rc<RgbaBuffer>,
    texture: RefCell<Option<gdk::Texture>>,
    surface: RefCell<Option<cairo::ImageSurface>>,
}

impl BakeCache {
    fn gdk_texture(&self) -> gdk::Texture {
        let mut t = self.texture.borrow_mut();
        if let Some(tex) = t.as_ref() {
            return tex.clone();
        }
        let tex = rgba_to_gdk_texture(&self.baked);
        *t = Some(tex.clone());
        tex
    }

    fn cairo_surface(&self) -> Option<cairo::ImageSurface> {
        let mut s = self.surface.borrow_mut();
        if let Some(surf) = s.as_ref() {
            return Some(surf.clone());
        }
        let surf = rgba_to_cairo_surface(&self.baked).ok()?;
        *s = Some(surf.clone());
        Some(surf)
    }
}

#[derive(Clone, PartialEq)]
struct AnnLayerKey {
    base_rev: u64,
    exclude_idx: Option<usize>,
    annotations_rev: u64,
    annotations_len: usize,
    active_edit_idx: Option<usize>,
    selected_non_text: Option<usize>,
    border: Option<(u32, [u8; 4])>,
    dev_w: i32,
    dev_h: i32,
}

struct AnnLayerCache {
    key: AnnLayerKey,
    ink_tex: Option<gdk::Texture>,
    hl_tex: Option<gdk::Texture>,
}

#[derive(Clone, PartialEq)]
pub struct ScaledBaseKey {
    base_rev: u64,
    redactions: Vec<RedactionKey>,
    dev_w: u32,
    dev_h: u32,
}

struct ScaledBaseCache {
    key: ScaledBaseKey,
    texture: gdk::Texture,
}

#[cfg(test)]
#[derive(Clone, PartialEq)]
struct ViewportCairoKey {
    base_rev: u64,
    exclude_idx: Option<usize>,
    annotations_rev: u64,
    annotations_len: usize,
    active_edit_idx: Option<usize>,
    selected_non_text: Option<usize>,
    border: Option<(u32, [u8; 4])>,
    dev_w: i32,
    dev_h: i32,
    scale_bits: u64,
    ix_bits: u64,
    iy_bits: u64,
    ds_bits: u64,
}

#[cfg(test)]
struct ViewportCairoCache {
    key: ViewportCairoKey,
    surface: cairo::ImageSurface,
}

fn redaction_keys_excluding(annotations: &[Annotation], exclude_idx: Option<usize>) -> Vec<RedactionKey> {
    annotations
        .iter()
        .enumerate()
        .filter(|(i, _)| Some(*i) != exclude_idx)
        .filter_map(|(_, a)| match a {
            Annotation::Blur { rect, radius } => {
                let r = rect.to_rect_i();
                Some((false, r.x, r.y, r.w, r.h, *radius))
            }
            Annotation::Pixelate { rect, block_size } => {
                let r = rect.to_rect_i();
                Some((true, r.x, r.y, r.w, r.h, *block_size))
            }
            _ => None,
        })
        .collect()
}

fn bake_excluding(base: &RgbaBuffer, annotations: &[Annotation], exclude_idx: Option<usize>) -> RgbaBuffer {
    let mut out = base.clone();
    for (i, ann) in annotations.iter().enumerate() {
        if Some(i) == exclude_idx {
            continue;
        }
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

impl CanvasState {
    pub fn new(doc: SnipDocument) -> Self {
        Self {
            session: EditorSession::new(doc),
            zoom: 1.0,
            pan: (0.0, 0.0),
            is_animating_view: false,
            hover_img_pt: None,
            border: None,
            ocr: None,
            active_text: None,
            pending_text_pt: None,
            hovered_text_idx: None,
            hovered_shape_idx: None,
            text_drag: TextBoxDrag::None,
            device_scale: 1.0,
            bake_cache: RefCell::new(None),
            ann_cache: RefCell::new(None),
            scaled_base_cache: RefCell::new(None),
            #[cfg(test)]
            vp_cairo_cache: RefCell::new(None),
        }
    }

    pub fn baked(&self) -> Option<(Rc<RgbaBuffer>, cairo::ImageSurface)> {
        self.baked_for(None).and_then(|(b, s, _, _)| Some((b, s?)))
    }

    fn baked_for(
        &self,
        exclude_idx: Option<usize>,
    ) -> Option<(Rc<RgbaBuffer>, Option<cairo::ImageSurface>, Option<gdk::Texture>, bool)> {
        self.baked_internal(exclude_idx, false)
    }

    fn baked_for_gsk(
        &self,
        exclude_idx: Option<usize>,
    ) -> (Rc<RgbaBuffer>, gdk::Texture, bool) {
        let (b, _, t, tr) = self
            .baked_internal(exclude_idx, true)
            .expect("GSK baked cache");
        (b, t.expect("GSK texture"), tr)
    }

    fn baked_internal(
        &self,
        exclude_idx: Option<usize>,
        want_texture: bool,
    ) -> Option<(Rc<RgbaBuffer>, Option<cairo::ImageSurface>, Option<gdk::Texture>, bool)> {
        let keys = redaction_keys_excluding(&self.session.doc.annotations, exclude_idx);
        let mut cache = self.bake_cache.borrow_mut();
        if let Some(c) = cache.as_ref() {
            if c.base_rev == self.session.doc.base_rev()
                && c.exclude_idx == exclude_idx
                && c.redactions == keys
            {
                let surf = if want_texture { None } else { c.cairo_surface() };
                let tex = if want_texture { Some(c.gdk_texture()) } else { None };
                return Some((Rc::clone(&c.baked), surf, tex, c.has_transparency));
            }
        }
        let has_transparency = buffer_has_transparency(&self.session.doc.base);
        let baked_buf = if exclude_idx.is_none() {
            bake_redactions(&self.session.doc.base, &self.session.doc.annotations, None)
        } else {
            bake_excluding(&self.session.doc.base, &self.session.doc.annotations, exclude_idx)
        };
        let baked = Rc::new(baked_buf);
        let entry = BakeCache {
            base_rev: self.session.doc.base_rev(),
            exclude_idx,
            redactions: keys,
            has_transparency,
            baked: Rc::clone(&baked),
            texture: RefCell::new(None),
            surface: RefCell::new(None),
        };
        let surf = if want_texture { None } else { entry.cairo_surface() };
        let tex = if want_texture { Some(entry.gdk_texture()) } else { None };
        *cache = Some(entry);
        Some((baked, surf, tex, has_transparency))
    }

    pub fn viewport(&self, widget_w: f64, widget_h: f64) -> ViewportTransform {
        self.viewport_with_pan(widget_w, widget_h, self.pan)
    }

    fn viewport_unpanned(&self, widget_w: f64, widget_h: f64) -> ViewportTransform {
        self.viewport_with_pan(widget_w, widget_h, (0.0, 0.0))
    }

    fn viewport_with_pan(&self, widget_w: f64, widget_h: f64, pan: (f64, f64)) -> ViewportTransform {
        let ds = self.device_scale.max(0.25);
        let mut vp = ViewportTransform::compute_with_max_fit(
            self.session.doc.width(),
            self.session.doc.height(),
            widget_w.max(1.0),
            widget_h.max(1.0),
            CANVAS_PADDING,
            self.zoom,
            pan,
            // The picture fills the window like in Windows Snipping Tool: a small snip or
            // crop stays at native DPI (FILL_MAX_UPSCALE), a large one is shrunk to fit.
            FILL_MAX_UPSCALE / ds,
        );
        // Nearly true size anyway (within 8 %)? Then show exactly 100 %: perfectly sharp
        // beats a hair bigger.
        let filling = (self.zoom - 1.0).abs() < 1e-6;
        if filling && vp.scale * ds > 1.0 && vp.scale * ds < 1.08 {
            vp = ViewportTransform::compute_with_max_fit(
                self.session.doc.width(),
                self.session.doc.height(),
                widget_w.max(1.0),
                widget_h.max(1.0),
                CANVAS_PADDING,
                self.zoom,
                pan,
                1.0 / ds,
            );
        }
        // Snap to the physical pixel grid so a 100 % view is not softened.
        vp.offset_x = (vp.offset_x * ds).round() / ds;
        vp.offset_y = (vp.offset_y * ds).round() / ds;
        vp
    }

    /// Resting minimum zoom: prevents shrinking a screenshot into a tiny postage stamp.
    pub fn min_rest_zoom(&self, widget_w: f64, widget_h: f64) -> f64 {
        let saved_zoom = self.zoom;
        let ds = self.device_scale.max(0.25);
        let fit_vp = ViewportTransform::compute_with_max_fit(
            self.session.doc.width(),
            self.session.doc.height(),
            widget_w.max(1.0),
            widget_h.max(1.0),
            CANVAS_PADDING,
            1.0,
            (0.0, 0.0),
            FILL_MAX_UPSCALE / ds,
        );
        let _ = saved_zoom;
        let fit_long = (fit_vp.img_w * fit_vp.scale)
            .max(fit_vp.img_h * fit_vp.scale)
            .max(1.0);
        MIN_REST_ZOOM.max((MIN_VISIBLE_LONG_SIDE / fit_long).min(1.0))
    }

    /// Switches between "fill the window" and true size (one picture pixel per screen pixel).
    pub fn toggle_fill_or_actual_size(&mut self, widget_w: f64, widget_h: f64) {
        let filling = (self.zoom - 1.0).abs() < 1e-6;
        self.reset_view();
        if filling {
            let fill_scale = self.viewport(widget_w, widget_h).scale;
            let actual = 1.0 / self.device_scale.max(0.25);
            // Already at true size when filling (picture is as big as the window allows).
            if (fill_scale - actual).abs() > 1e-3 {
                self.zoom = (actual / fill_scale).clamp(self.min_rest_zoom(widget_w, widget_h), MAX_REST_ZOOM);
            }
        }
    }

    /// True zoom in percent, where 100 means one screenshot pixel per screen pixel.
    pub fn zoom_percent(&self, widget_w: f64, widget_h: f64) -> i32 {
        (self.viewport(widget_w, widget_h).scale * self.device_scale * 100.0).round() as i32
    }

    pub fn reset_view(&mut self) {
        self.zoom = 1.0;
        self.pan = (0.0, 0.0);
        self.is_animating_view = false;
        // The picture just changed size or place; the remembered pointer spot no longer
        // matches, so the pen tip must not be drawn there until the pointer moves again.
        self.hover_img_pt = None;
        self.pending_text_pt = None;
    }

    /// Maximum horizontal and vertical pan offsets while keeping the photo strictly inside the
    /// viewport (when zoomed in, pan scrolls edges into view; when zoomed out, pan glides the
    /// photo across the empty canvas margin without losing it off-screen).
    pub fn pan_limits(&self, widget_w: f64, widget_h: f64) -> (f64, f64) {
        let vp = self.viewport_unpanned(widget_w, widget_h);
        let draw_w = vp.img_w * vp.scale;
        let draw_h = vp.img_h * vp.scale;
        (
            ((draw_w - widget_w).abs() * 0.5).max(0.0),
            ((draw_h - widget_h).abs() * 0.5).max(0.0),
        )
    }

    pub fn clamp_pan(&mut self, widget_w: f64, widget_h: f64) {
        let (max_px, max_py) = self.pan_limits(widget_w, widget_h);
        self.pan = (
            self.pan.0.clamp(-max_px, max_px),
            self.pan.1.clamp(-max_py, max_py),
        );
    }

    pub fn set_zoom_around(
        &mut self,
        target_zoom: f64,
        focal_widget: (f64, f64),
        widget_w: f64,
        widget_h: f64,
    ) {
        let min_z = self.min_rest_zoom(widget_w, widget_h);
        let img_pt = self.viewport(widget_w, widget_h).widget_to_image(focal_widget);
        self.zoom = target_zoom.clamp(min_z, MAX_REST_ZOOM);
        self.pan = (0.0, 0.0);
        let vp_now = self.viewport(widget_w, widget_h);
        let draw_w = vp_now.img_w * vp_now.scale;
        let draw_h = vp_now.img_h * vp_now.scale;
        if (self.zoom - 1.0).abs() < 1e-6 && draw_w <= widget_w + 0.5 && draw_h <= widget_h + 0.5 {
            self.pan = (0.0, 0.0);
            return;
        }
        let (wx_now, wy_now) = vp_now.image_to_widget(img_pt);
        self.pan = (focal_widget.0 - wx_now, focal_widget.1 - wy_now);
        self.clamp_pan(widget_w, widget_h);
    }

    /// Computes resting `(target_zoom, target_pan)` for spring snapback after a pinch release.
    pub fn compute_pinch_snapback(&self, widget_w: f64, widget_h: f64) -> (f64, (f64, f64)) {
        let min_z = self.min_rest_zoom(widget_w, widget_h);
        let mut target_zoom = self.zoom.clamp(min_z, MAX_REST_ZOOM);
        if (target_zoom - 1.0).abs() <= SNAP_ONE_DETENT {
            target_zoom = 1.0;
        }
        let mut probe = CanvasState::new(self.session.doc.clone());
        probe.device_scale = self.device_scale;
        probe.zoom = target_zoom;
        let vp = probe.viewport_unpanned(widget_w, widget_h);
        let draw_w = vp.img_w * vp.scale;
        let draw_h = vp.img_h * vp.scale;

        if (target_zoom - 1.0).abs() < 1e-6 && draw_w <= widget_w + 0.5 && draw_h <= widget_h + 0.5
        {
            return (1.0, (0.0, 0.0));
        }
        let ratio = (target_zoom / self.zoom.max(1e-4)).clamp(0.25, 4.0);
        let (max_px, max_py) = probe.pan_limits(widget_w, widget_h);
        let target_pan = (
            (self.pan.0 * ratio).clamp(-max_px, max_px),
            (self.pan.1 * ratio).clamp(-max_py, max_py),
        );
        (target_zoom, target_pan)
    }

    pub fn is_drawing(&self) -> bool {
        self.session.is_interacting() || !matches!(self.text_drag, TextBoxDrag::None)
    }

    pub fn apply_active_crop(&mut self) -> bool {
        let changed = self.session.apply_active_crop();
        if changed {
            self.reset_view();
        }
        changed
    }
}

#[derive(Clone)]
pub struct CanvasCallbacks {
    pub on_state_changed: Rc<dyn Fn(bool)>,
    pub on_color_picked: Rc<dyn Fn(String)>,
    pub on_crop_changed: Rc<dyn Fn(Option<RectI>)>,
}

pub struct EditorCanvas {
    pub overlay: gtk::Overlay,
    pub da: CanvasView,
    pub state: Rc<RefCell<CanvasState>>,
    commit_text_fn: Rc<dyn Fn()>,
    text_view: gtk::TextView,
    text_buf: gtk::TextBuffer,
    start_blink: Rc<dyn Fn()>,
    suppress_sync: Rc<Cell<bool>>,
    hover_widget: gtk::DrawingArea,
    hover_state: Rc<RefCell<HoverOverlayState>>,
}

impl EditorCanvas {
    pub fn new(doc: SnipDocument, callbacks: CanvasCallbacks) -> Rc<Self> {
        let state = Rc::new(RefCell::new(CanvasState::new(doc)));
        let overlay = gtk::Overlay::new();
        overlay.add_css_class("canvas-well");
        overlay.set_hexpand(true);
        overlay.set_vexpand(true);

        let da = CanvasView::new(Rc::clone(&state), {
            let cb = callbacks.clone();
            Rc::new(move || (cb.on_state_changed)(false))
        });
        overlay.set_child(Some(&da));

        // Tiny overlay widget for hover pen-tip & ColorPicker loupe: repainting it never
        // invalidates or repaints the main canvas.
        let hover_state = Rc::new(RefCell::new(HoverOverlayState::Hidden));
        let hover_widget = gtk::DrawingArea::new();
        hover_widget.set_can_target(false);
        hover_widget.set_focusable(false);
        hover_widget.set_halign(gtk::Align::Start);
        hover_widget.set_valign(gtk::Align::Start);
        hover_widget.set_visible(false);
        {
            let hs = Rc::clone(&hover_state);
            hover_widget.set_draw_func(move |_, cr, _, _| {
                paint_hover_widget(cr, &hs.borrow());
            });
        }
        overlay.add_overlay(&hover_widget);

        // Hidden single-widget IME / multi-line keyboard engine; all visuals (text,
        // selection highlight, blinking caret) are painted directly onto the picture.
        let text_view = gtk::TextView::new();
        text_view.add_css_class("hidden-text-input");
        text_view.set_opacity(0.0);
        text_view.set_can_target(false);
        text_view.set_focusable(true);
        text_view.set_size_request(1, 1);
        text_view.set_halign(gtk::Align::Start);
        text_view.set_valign(gtk::Align::Start);
        text_view.set_visible(false);
        let text_buf = text_view.buffer();
        text_buf.set_enable_undo(true);
        overlay.add_overlay(&text_view);

        let suppress_sync = Rc::new(Cell::new(false));
        let blink_timer: Rc<RefCell<Option<glib::SourceId>>> = Rc::new(RefCell::new(None));

        let stop_blink = {
            let bt = Rc::clone(&blink_timer);
            Rc::new(move || {
                if let Some(id) = bt.borrow_mut().take() {
                    id.remove();
                }
            })
        };
        let start_blink: Rc<dyn Fn()> = {
            let bt = Rc::clone(&blink_timer);
            let st = Rc::clone(&state);
            let da_weak = da.downgrade();
            Rc::new(move || {
                if let Some(id) = bt.borrow_mut().take() {
                    id.remove();
                }
                let bt_inner = Rc::clone(&bt);
                let st_inner = Rc::clone(&st);
                let da_w = da_weak.clone();
                let id = glib::timeout_add_local(std::time::Duration::from_millis(530), move || {
                    let Some(da_up) = da_w.upgrade() else {
                        *bt_inner.borrow_mut() = None;
                        return glib::ControlFlow::Break;
                    };
                    let keep_going = {
                        let mut s = st_inner.borrow_mut();
                        if let Some(edit) = s.active_text.as_mut() {
                            edit.caret_visible = !edit.caret_visible;
                            true
                        } else {
                            false
                        }
                    };
                    if keep_going {
                        da_up.queue_draw();
                        glib::ControlFlow::Continue
                    } else {
                        *bt_inner.borrow_mut() = None;
                        glib::ControlFlow::Break
                    }
                });
                *bt.borrow_mut() = Some(id);
            })
        };

        {
            let sb = Rc::clone(&stop_blink);
            da.connect_destroy(move |_| sb());
        }

        // Sync live TextBuffer edits / cursor moves / selections directly into ActiveTextEdit.
        let sync_from_buf = {
            let st = Rc::clone(&state);
            let tb = text_buf.clone();
            let da_ref = da.clone();
            let sup = Rc::clone(&suppress_sync);
            Rc::new(move || {
                if sup.get() {
                    return;
                }
                let txt = tb.text(&tb.start_iter(), &tb.end_iter(), false).to_string();
                let ins = tb.get_insert();
                let cursor_char = tb.iter_at_mark(&ins).offset().max(0) as usize;
                let selection = tb.selection_bounds().map(|(a, b)| {
                    let oa = a.offset().max(0) as usize;
                    let ob = b.offset().max(0) as usize;
                    (oa.min(ob), oa.max(ob))
                });
                let drew = {
                    let mut s = st.borrow_mut();
                    if let Some(edit) = s.active_text.as_mut() {
                        edit.text = txt;
                        edit.cursor_char = cursor_char;
                        edit.selection = selection;
                        edit.caret_visible = true;
                        true
                    } else {
                        false
                    }
                };
                if drew {
                    da_ref.queue_draw();
                }
            })
        };
        {
            let sf = Rc::clone(&sync_from_buf);
            text_buf.connect_changed(move |_| sf());
            let sf2 = Rc::clone(&sync_from_buf);
            text_buf.connect_mark_set(move |_, _, _| sf2());
        }

        // Commit helper (never holds state borrow across callbacks)
        let commit_text_fn: Rc<dyn Fn()> = {
            let st = Rc::clone(&state);
            let da_ref = da.clone();
            let tv_ref = text_view.clone();
            let tb_ref = text_buf.clone();
            let sup = Rc::clone(&suppress_sync);
            let sb = Rc::clone(&stop_blink);
            let cb = callbacks.clone();
            Rc::new(move || {
                sb();
                let edit = {
                    let mut s = st.borrow_mut();
                    s.text_drag = TextBoxDrag::None;
                    s.hovered_text_idx = None;
                    s.hovered_shape_idx = None;
                    s.pending_text_pt = None;
                    s.active_text.take()
                };
                sup.set(true);
                tb_ref.set_text("");
                sup.set(false);
                tv_ref.set_visible(false);
                let Some(edit) = edit else {
                    return;
                };
                let changed = {
                    let mut s = st.borrow_mut();
                    match edit.target {
                        TextEditTarget::New => {
                            if edit.text.trim().is_empty() {
                                false
                            } else {
                                s.session.doc.push_annotation(Annotation::Text {
                                    pos: edit.pos,
                                    text: edit.text,
                                    color: edit.color,
                                    font_size: edit.font_size,
                                    pill_bg: edit.pill_bg,
                                });
                                true
                            }
                        }
                        TextEditTarget::Edit(idx) => s.session.doc.update_text_full(
                            idx,
                            edit.pos,
                            edit.text,
                            edit.color,
                            edit.font_size,
                            edit.pill_bg,
                        ),
                    }
                };
                da_ref.queue_draw();
                if changed {
                    (cb.on_state_changed)(true);
                }
            })
        };

        // Capture-phase Enter (commit) / Shift+Enter (newline) / Esc (cancel) on hidden TextView.
        {
            let ek = gtk::EventControllerKey::new();
            ek.set_propagation_phase(gtk::PropagationPhase::Capture);
            let st = Rc::clone(&state);
            let da_ref = da.clone();
            let tv_ref = text_view.clone();
            let tb_ref = text_buf.clone();
            let sup = Rc::clone(&suppress_sync);
            let sb = Rc::clone(&stop_blink);
            let c_fn = Rc::clone(&commit_text_fn);
            ek.connect_key_pressed(move |_, key, _, mods| {
                if !st.borrow().active_text.is_some() {
                    return glib::Propagation::Proceed;
                }
                let shift = mods.contains(gdk::ModifierType::SHIFT_MASK);
                if (key == gdk::Key::Return || key == gdk::Key::KP_Enter) && !shift {
                    c_fn();
                    da_ref.grab_focus();
                    return glib::Propagation::Stop;
                }
                if key == gdk::Key::Escape {
                    sb();
                    {
                        let mut s = st.borrow_mut();
                        s.active_text = None;
                        s.pending_text_pt = None;
                        s.text_drag = TextBoxDrag::None;
                    }
                    sup.set(true);
                    tb_ref.set_text("");
                    sup.set(false);
                    tv_ref.set_visible(false);
                    da_ref.grab_focus();
                    da_ref.queue_draw();
                    return glib::Propagation::Stop;
                }
                glib::Propagation::Proceed
            });
            text_view.add_controller(ek);
        }

        let canvas = Rc::new(Self {
            overlay,
            da: da.clone(),
            state: Rc::clone(&state),
            commit_text_fn: Rc::clone(&commit_text_fn),
            text_view: text_view.clone(),
            text_buf: text_buf.clone(),
            start_blink: Rc::clone(&start_blink),
            suppress_sync: Rc::clone(&suppress_sync),
            hover_widget: hover_widget.clone(),
            hover_state: Rc::clone(&hover_state),
        });

        let sync_hover_widget = {
            let st = Rc::clone(&state);
            let da_ref = da.clone();
            let hw = hover_widget.clone();
            let hs = Rc::clone(&hover_state);
            Rc::new(move |wx: f64, wy: f64| {
                enum HoverReq {
                    Hide,
                    Show {
                        mx: i32,
                        my: i32,
                        w: i32,
                        h: i32,
                        state: HoverOverlayState,
                    },
                }
                let req = {
                    let s = st.borrow();
                    let widget_w = da_ref.width() as f64;
                    let widget_h = da_ref.height() as f64;
                    let vp = s.viewport(widget_w, widget_h);
                    if s.active_text.is_some() || s.ocr.is_some() {
                        HoverReq::Hide
                    } else if matches!(s.session.tool, ToolKind::Pen | ToolKind::Highlighter) {
                        let (color, width, alpha) = if s.session.tool == ToolKind::Pen {
                            (s.session.pen_color, s.session.pen_width, 1.0)
                        } else {
                            (s.session.highlighter_color, s.session.highlighter_width, 0.55)
                        };
                        let r = (width * vp.scale * 0.5).max(2.0);
                        let half = (r + 5.0).ceil();
                        let size = (half as i32) * 2;
                        let mx = (wx - half).round().max(0.0) as i32;
                        let my = (wy - half).round().max(0.0) as i32;
                        HoverReq::Show {
                            mx,
                            my,
                            w: size,
                            h: size,
                            state: HoverOverlayState::PenTip {
                                cx: wx - mx as f64,
                                cy: wy - my as f64,
                                radius: r,
                                color,
                                alpha,
                            },
                        }
                    } else if s.session.tool == ToolKind::ColorPicker
                        && s.session.doc.width() > 0
                        && s.session.doc.height() > 0
                    {
                        if let Some(pt) = s.hover_img_pt {
                            let ix_p = (pt.0.floor() as i32)
                                .clamp(0, s.session.doc.width() as i32 - 1);
                            let iy_p = (pt.1.floor() as i32)
                                .clamp(0, s.session.doc.height() as i32 - 1);
                            let sample = s
                                .baked_for(None)
                                .and_then(|(b, _, _, _)| sample_pixel(&b, ix_p, iy_p))
                                .or_else(|| sample_pixel(&s.session.doc.base, ix_p, iy_p));
                            if let Some((r, g, b, _)) = sample {
                                let (sx, sy) = vp.image_to_widget(pt);
                                let mx = (sx + 18.0).clamp(0.0, (widget_w - 104.0).max(0.0)) as i32;
                                let my = (sy - 38.0).clamp(0.0, (widget_h - 34.0).max(0.0)) as i32;
                                HoverReq::Show {
                                    mx,
                                    my,
                                    w: 104,
                                    h: 34,
                                    state: HoverOverlayState::Loupe {
                                        r,
                                        g,
                                        b,
                                        hex: format_hex(r, g, b),
                                    },
                                }
                            } else {
                                HoverReq::Hide
                            }
                        } else {
                            HoverReq::Hide
                        }
                    } else {
                        HoverReq::Hide
                    }
                };
                match req {
                    HoverReq::Hide => {
                        *hs.borrow_mut() = HoverOverlayState::Hidden;
                        if hw.is_visible() {
                            hw.set_visible(false);
                        }
                    }
                    HoverReq::Show {
                        mx,
                        my,
                        w,
                        h,
                        state,
                    } => {
                        *hs.borrow_mut() = state;
                        hw.set_size_request(w, h);
                        hw.set_margin_start(mx);
                        hw.set_margin_top(my);
                        if !hw.is_visible() {
                            hw.set_visible(true);
                        }
                        hw.queue_draw();
                    }
                }
            })
        };

        // Motion tracking (shape, text layer & crop cursors + separate hover_widget for pen/loupe)
        let last_pointer_widget: Rc<RefCell<Option<(f64, f64)>>> = Rc::new(RefCell::new(None));
        let motion = gtk::EventControllerMotion::new();
        {
            let st = Rc::clone(&state);
            let da_ref = da.clone();
            let shw = Rc::clone(&sync_hover_widget);
            let lpw = Rc::clone(&last_pointer_widget);
            motion.connect_motion(move |_, x, y| {
                *lpw.borrow_mut() = Some((x, y));
                let (cursor_name, need_canvas_redraw) = {
                    let mut s = st.borrow_mut();
                    let vp = viewport_for(&s, &da_ref);
                    let img_pt = vp.widget_to_image((x, y));
                    s.hover_img_pt = Some(img_pt);

                    let prev_hover = s.hovered_text_idx;
                    let mut next_hover = None;
                    let prev_shape_hover = s.hovered_shape_idx;
                    let mut next_shape_hover = None;

                    let cursor = if !matches!(s.text_drag, TextBoxDrag::None) {
                        None
                    } else if let Some(edit) = &s.active_text {
                        let frame = measure_text_box_detached(edit.pos, &edit.text, edit.font_size);
                        let zone = hit_text_frame(frame, img_pt, vp.scale);
                        Some(match zone {
                            TextBoxZone::Outside => {
                                if let Some(idx) = hit_dormant_text(
                                    &s.session.doc.annotations,
                                    img_pt,
                                    4.0 / vp.scale,
                                ) {
                                    if !matches!(edit.target, TextEditTarget::Edit(ei) if ei == idx)
                                    {
                                        next_hover = Some(idx);
                                    }
                                }
                                if next_hover.is_some() {
                                    "text"
                                } else {
                                    "default"
                                }
                            }
                            _ => cursor_for_text_zone(zone, "text"),
                        })
                    } else if s.ocr.is_some() {
                        None
                    } else if s.session.tool == ToolKind::Crop {
                        s.session.crop_rect.map(|crop| {
                            let h = hit_test_crop_handle(crop, img_pt, 14.0 / vp.scale);
                            cursor_for_handle(h)
                        })
                    } else if matches!(
                        s.session.tool,
                        ToolKind::ColorPicker | ToolKind::Pen | ToolKind::Highlighter
                    ) {
                        None
                    } else if s.session.tool == ToolKind::Text {
                        next_hover =
                            hit_dormant_text(&s.session.doc.annotations, img_pt, 4.0 / vp.scale);
                        Some("text")
                    } else if s.session.tool == ToolKind::Select {
                        let corner_cursor = s.session.doc.selected.and_then(|idx| {
                            match s.session.doc.annotations.get(idx) {
                                Some(Annotation::Text { pos, text, font_size, .. }) => {
                                    let frame = measure_text_box_detached(*pos, text, *font_size);
                                    match hit_text_frame(frame, img_pt, vp.scale) {
                                        TextBoxZone::Corner(c) => {
                                            Some(cursor_for_text_zone(TextBoxZone::Corner(c), "grab"))
                                        }
                                        TextBoxZone::Border | TextBoxZone::Inside => Some("grab"),
                                        TextBoxZone::Outside => None,
                                    }
                                }
                                _ => None,
                            }
                        });
                        if let Some(c) = corner_cursor {
                            Some(c)
                        } else {
                            next_hover =
                                hit_dormant_text(&s.session.doc.annotations, img_pt, 4.0 / vp.scale);
                            let over_shape = s
                                .session
                                .hit_selected_handle(img_pt, HANDLE_GRAB_PX / vp.scale)
                                .is_some();
                            if over_shape {
                                Some("move")
                            } else if next_hover.is_some()
                                || (!s.session.is_interacting()
                                    && s.session
                                        .doc
                                        .annotations
                                        .iter()
                                        .rev()
                                        .any(|a| a.hit_test(img_pt, 8.0 / vp.scale)))
                            {
                                Some("grab")
                            } else {
                                Some(cursor_for_tool(ToolKind::Select))
                            }
                        }
                    } else if tool_edits_shapes(s.session.tool) {
                        if s.session.is_interacting() {
                            None
                        } else {
                            let (c, hit_idx) = shape_tool_hover(&s, &vp, img_pt);
                            next_shape_hover = hit_idx;
                            Some(c)
                        }
                    } else {
                        None
                    };

                    s.hovered_text_idx = next_hover;
                    s.hovered_shape_idx = next_shape_hover;
                    (
                        cursor,
                        prev_hover != next_hover || prev_shape_hover != next_shape_hover,
                    )
                };
                if let Some(name) = cursor_name {
                    da_ref.set_cursor_from_name(Some(name));
                }
                shw(x, y);
                if need_canvas_redraw {
                    da_ref.queue_draw();
                }
            });
        }
        {
            let st = Rc::clone(&state);
            let da_ref = da.clone();
            let hw = hover_widget.clone();
            let hs = Rc::clone(&hover_state);
            let lpw = Rc::clone(&last_pointer_widget);
            motion.connect_leave(move |_| {
                *lpw.borrow_mut() = None;
                let need_redraw = {
                    let mut s = st.borrow_mut();
                    s.hover_img_pt = None;
                    let t = s.hovered_text_idx.take().is_some();
                    let sh = s.hovered_shape_idx.take().is_some();
                    t || sh
                };
                *hs.borrow_mut() = HoverOverlayState::Hidden;
                if hw.is_visible() {
                    hw.set_visible(false);
                }
                if need_redraw {
                    da_ref.queue_draw();
                }
            });
        }
        da.add_controller(motion);

        // Primary drag interaction (delegated to EditorSession; borrows always dropped before GTK calls)
        let drag_start_widget: Rc<RefCell<(f64, f64)>> = Rc::new(RefCell::new((0.0, 0.0)));
        let drag_click_count: Rc<RefCell<i32>> = Rc::new(RefCell::new(1));
        let click_tracker = gtk::GestureClick::new();
        click_tracker.set_button(gdk::BUTTON_PRIMARY);
        {
            let cc = Rc::clone(&drag_click_count);
            click_tracker.connect_pressed(move |_, n_press, _, _| {
                *cc.borrow_mut() = n_press;
            });
        }
        da.add_controller(click_tracker);

        let drag = gtk::GestureDrag::new();
        drag.set_button(gdk::BUTTON_PRIMARY);
        {
            let st = Rc::clone(&state);
            let da_ref = da.clone();
            let w_start = Rc::clone(&drag_start_widget);
            let cc = Rc::clone(&drag_click_count);
            let tv_ref = text_view.clone();
            let tb_ref = text_buf.clone();
            let sup = Rc::clone(&suppress_sync);
            let sb = Rc::clone(&start_blink);
            let commit_fn = Rc::clone(&commit_text_fn);
            let cb = callbacks.clone();

            drag.connect_drag_begin(move |g, x, y| {
                *w_start.borrow_mut() = (x, y);
                let shift = g
                    .current_event_state()
                    .contains(gdk::ModifierType::SHIFT_MASK);
                let n_press = *cc.borrow();

                // First: if an active text layer is open, check its corners, border/grip, or interior.
                let mut was_editing = false;
                let active_outcome: Option<(TextBeginAction, Option<&'static str>)> = {
                    let mut s = st.borrow_mut();
                    if s.active_text.is_some() {
                        let vp = viewport_for(&s, &da_ref);
                        let img_pt = vp.widget_to_image((x, y));
                        let clamped = s.session.clamp_pt(img_pt);
                        let (pos, text, font_size) = {
                            let edit = s.active_text.as_ref().unwrap();
                            (edit.pos, edit.text.clone(), edit.font_size)
                        };
                        let frame = measure_text_box_detached(pos, &text, font_size);
                        match hit_text_frame(frame, img_pt, vp.scale) {
                            TextBoxZone::Corner(c) => {
                                s.text_drag = TextBoxDrag::Resizing {
                                    corner: c,
                                    start_frame: frame,
                                    start_font_size: font_size,
                                };
                                Some((
                                    TextBeginAction::None,
                                    Some(cursor_for_text_zone(TextBoxZone::Corner(c), "text")),
                                ))
                            }
                            TextBoxZone::Border => {
                                s.text_drag = TextBoxDrag::Moving {
                                    start_img_pt: clamped,
                                    start_pos: pos,
                                };
                                Some((TextBeginAction::None, Some("grabbing")))
                            }
                            TextBoxZone::Inside => {
                                let char_idx = text_char_index_at(pos, &text, font_size, img_pt);
                                if let Some(edit) = s.active_text.as_mut() {
                                    edit.caret_visible = true;
                                }
                                let action = if n_press >= 3 {
                                    s.text_drag = TextBoxDrag::None;
                                    TextBeginAction::SelectRange(0, text.chars().count())
                                } else if n_press == 2 {
                                    s.text_drag = TextBoxDrag::None;
                                    let (a, b) = word_bounds_at(&text, char_idx);
                                    TextBeginAction::SelectRange(a, b)
                                } else if shift {
                                    s.text_drag = TextBoxDrag::None;
                                    TextBeginAction::ExtendTo(char_idx)
                                } else {
                                    s.text_drag = TextBoxDrag::Selecting {
                                        anchor_char: char_idx,
                                    };
                                    TextBeginAction::MoveCaret { pos_char: char_idx }
                                };
                                Some((action, Some("text")))
                            }
                            TextBoxZone::Outside => {
                                was_editing = true;
                                None
                            }
                        }
                    } else {
                        None
                    }
                };

                if let Some((action, cursor_opt)) = active_outcome {
                    if let Some(c) = cursor_opt {
                        da_ref.set_cursor_from_name(Some(c));
                    }
                    match action {
                        TextBeginAction::None => {}
                        TextBeginAction::MoveCaret { pos_char } => {
                            let iter = tb_ref.iter_at_offset(pos_char as i32);
                            tb_ref.place_cursor(&iter);
                        }
                        TextBeginAction::SelectRange(a, b) => {
                            let ia = tb_ref.iter_at_offset(a as i32);
                            let ib = tb_ref.iter_at_offset(b as i32);
                            tb_ref.select_range(&ia, &ib);
                        }
                        TextBeginAction::ExtendTo(pos_char) => {
                            let b = tb_ref.iter_at_mark(&tb_ref.selection_bound());
                            let ia = tb_ref.iter_at_offset(pos_char as i32);
                            tb_ref.select_range(&ia, &b);
                        }
                    }
                    tv_ref.grab_focus();
                    sb();
                    da_ref.queue_draw();
                    return;
                }

                if was_editing {
                    commit_fn();
                }
                da_ref.grab_focus();

                let (res, is_select_tool, color_picker_override, text_edit_init, new_cursor, ocr_handled) = {
                    let mut s = st.borrow_mut();
                    s.hovered_shape_idx = None;
                    let vp = viewport_for(&s, &da_ref);
                    let img_pt = vp.widget_to_image((x, y));
                    let clamped = s.session.clamp_pt(img_pt);
                    let prev_selected = s.session.doc.selected;

                    if let Some(ocr) = s.ocr.as_mut() {
                        ocr.drag_origin = Some(clamped);
                        ocr.drag_rect = None;
                        ocr.selected = ocr.doc.word_at(clamped).into_iter().collect();
                        (
                            snipv_core::PointerEventResult {
                                needs_redraw: true,
                                ..Default::default()
                            },
                            false,
                            None,
                            None,
                            None,
                            true,
                        )
                    } else if s.session.tool == ToolKind::Select {
                        let select_corner = s.session.doc.selected.and_then(|idx| {
                            if let Some(Annotation::Text { pos, text, font_size, .. }) =
                                s.session.doc.annotations.get(idx)
                            {
                                let frame = measure_text_box_detached(*pos, text, *font_size);
                                if let TextBoxZone::Corner(c) =
                                    hit_text_frame(frame, img_pt, vp.scale)
                                {
                                    return Some((idx, c, frame, *font_size));
                                }
                            }
                            None
                        });
                        if let Some((idx, corner, start_frame, start_font_size)) = select_corner {
                            s.text_drag = TextBoxDrag::SelectResizingText {
                                idx,
                                corner,
                                start_frame,
                                start_font_size,
                                pushed_undo: false,
                            };
                            (
                                snipv_core::PointerEventResult::default(),
                                false,
                                None,
                                None,
                                Some(cursor_for_text_zone(TextBoxZone::Corner(corner), "grab")),
                                false,
                            )
                        } else if n_press >= 2 {
                            if let Some(idx) =
                                hit_dormant_text(&s.session.doc.annotations, img_pt, 6.0 / vp.scale)
                            {
                                let wake = wake_dormant_text(&mut s, idx, img_pt, &vp);
                                (
                                    snipv_core::PointerEventResult {
                                        needs_redraw: true,
                                        ..Default::default()
                                    },
                                    false,
                                    None,
                                    wake,
                                    Some("text"),
                                    false,
                                )
                            } else {
                                let hit_tol = 8.0 / vp.scale;
                                let res = s.session.pointer_down(
                                    img_pt,
                                    shift,
                                    HANDLE_GRAB_PX / vp.scale,
                                    hit_tol,
                                    n_press,
                                );
                                let c = drag_cursor_for(&s.session.drag);
                                (res, true, None, None, c, false)
                            }
                        } else {
                            let hit_tol = 8.0 / vp.scale;
                            let res = s.session.pointer_down(
                                img_pt,
                                shift,
                                HANDLE_GRAB_PX / vp.scale,
                                hit_tol,
                                n_press,
                            );
                            let c = drag_cursor_for(&s.session.drag);
                            (res, true, None, None, c, false)
                        }
                    } else if s.session.tool == ToolKind::Text {
                        if let Some(idx) =
                            hit_dormant_text(&s.session.doc.annotations, img_pt, 4.0 / vp.scale)
                        {
                            s.pending_text_pt = None;
                            let wake = wake_dormant_text(&mut s, idx, img_pt, &vp);
                            (
                                snipv_core::PointerEventResult {
                                    needs_redraw: true,
                                    ..Default::default()
                                },
                                false,
                                None,
                                wake,
                                Some("text"),
                                false,
                            )
                        } else if was_editing {
                            // Clicking empty space lays the active text layer dormant AND arms
                            // this spot so typing immediately opens a new text box right here.
                            s.pending_text_pt = Some(clamped);
                            (
                                snipv_core::PointerEventResult {
                                    needs_redraw: true,
                                    ..Default::default()
                                },
                                false,
                                None,
                                None,
                                Some("text"),
                                false,
                            )
                        } else {
                            let f = s.session.font_size;
                            let c = s.session.pen_color;
                            let p = s.session.text_pill_bg;
                            let pos = (
                                clamp_safe(
                                    clamped.0,
                                    0.0,
                                    (s.session.doc.width() as f64 - 8.0).max(0.0),
                                ),
                                clamp_safe(
                                    (clamped.1 - f * 0.45).max(0.0),
                                    0.0,
                                    (s.session.doc.height() as f64 - 8.0).max(0.0),
                                ),
                            );
                            let wpos = vp.image_to_widget(pos);
                            s.hovered_text_idx = None;
                            s.pending_text_pt = None;
                            s.text_drag = TextBoxDrag::None;
                            s.active_text = Some(ActiveTextEdit {
                                target: TextEditTarget::New,
                                pos,
                                color: c,
                                font_size: f,
                                pill_bg: p,
                                text: String::new(),
                                cursor_char: 0,
                                selection: None,
                                caret_visible: true,
                            });
                            (
                                snipv_core::PointerEventResult {
                                    needs_redraw: true,
                                    ..Default::default()
                                },
                                false,
                                None,
                                Some((String::new(), 0usize, wpos)),
                                Some("text"),
                                false,
                            )
                        }
                    } else {
                        let handle_tol = if s.session.tool == ToolKind::Crop {
                            14.0 / vp.scale
                        } else {
                            HANDLE_GRAB_PX / vp.scale
                        };
                        let hit_tol = 8.0 / vp.scale;
                        let res = s
                            .session
                            .pointer_down(img_pt, shift, handle_tol, hit_tol, n_press);
                        let mut res = res;
                        let mut picked = None;
                        if s.session.tool == ToolKind::ColorPicker
                            && s.session.doc.width() > 0
                            && s.session.doc.height() > 0
                        {
                            let sx = (clamped.0.floor() as i32)
                                .clamp(0, s.session.doc.width() as i32 - 1);
                            let sy = (clamped.1.floor() as i32)
                                .clamp(0, s.session.doc.height() as i32 - 1);
                            if let Some((baked, _)) = s.baked() {
                                if let Some((r, g, b, _)) = sample_pixel(&baked, sx, sy) {
                                    picked = Some(format_hex(r, g, b));
                                }
                            }
                            res.picked_color = None;
                        }
                        let sel_changed = prev_selected != s.session.doc.selected;
                        let drag_cursor = drag_cursor_for(&s.session.drag);
                        (res, sel_changed, picked, None, drag_cursor, false)
                    }
                };

                if ocr_handled {
                    da_ref.queue_draw();
                    (cb.on_state_changed)(false);
                    return;
                }
                if let Some(c) = new_cursor {
                    da_ref.set_cursor_from_name(Some(c));
                }
                if let Some(hex) = color_picker_override {
                    (cb.on_color_picked)(hex);
                } else if let Some(hex) = res.picked_color {
                    (cb.on_color_picked)(hex);
                }
                if let Some((initial, cursor_char, wpos)) = text_edit_init {
                    tv_ref.set_margin_start(
                        (wpos.0 as i32).clamp(4, (da_ref.width() - 8).max(4)),
                    );
                    tv_ref.set_margin_top(
                        (wpos.1 as i32).clamp(4, (da_ref.height() - 8).max(4)),
                    );
                    sup.set(true);
                    tb_ref.set_text(&initial);
                    let iter = tb_ref.iter_at_offset(cursor_char as i32);
                    tb_ref.place_cursor(&iter);
                    sup.set(false);
                    tv_ref.set_visible(true);
                    tv_ref.grab_focus();
                    sb();
                }
                if res.needs_redraw {
                    da_ref.queue_draw();
                }
                if (res.modified && !st.borrow().is_drawing()) || is_select_tool {
                    (cb.on_state_changed)(res.modified && !st.borrow().is_drawing());
                }
            });
        }
        {
            let st = Rc::clone(&state);
            let da_ref = da.clone();
            let tv_ref = text_view.clone();
            let tb_ref = text_buf.clone();
            let w_start = Rc::clone(&drag_start_widget);
            let cb = callbacks.clone();
            let shw = Rc::clone(&sync_hover_widget);

            drag.connect_drag_update(move |g, dx, dy| {
                let shift = g
                    .current_event_state()
                    .contains(gdk::ModifierType::SHIFT_MASK);
                let (wx, wy) = {
                    let s = *w_start.borrow();
                    (s.0 + dx, s.1 + dy)
                };
                enum DragUpdateOutcome {
                    TextMargins((f64, f64)),
                    TextSelectChars(usize, usize),
                    SelectResizedText,
                    Ocr,
                    Core(snipv_core::PointerEventResult),
                }
                let outcome = {
                    let mut s = st.borrow_mut();
                    let vp = viewport_for(&s, &da_ref);
                    let img_pt = vp.widget_to_image((wx, wy));
                    let clamped = s.session.clamp_pt(img_pt);
                    s.hover_img_pt = Some(clamped);
                    let doc_w = s.session.doc.width() as f64;
                    let doc_h = s.session.doc.height() as f64;

                    match s.text_drag {
                        TextBoxDrag::Moving {
                            start_img_pt,
                            start_pos,
                        } => {
                            let new_pos = (
                                clamp_safe(
                                    start_pos.0 + (clamped.0 - start_img_pt.0),
                                    0.0,
                                    (doc_w - 8.0).max(0.0),
                                ),
                                clamp_safe(
                                    start_pos.1 + (clamped.1 - start_img_pt.1),
                                    0.0,
                                    (doc_h - 8.0).max(0.0),
                                ),
                            );
                            if let Some(edit) = s.active_text.as_mut() {
                                edit.pos = new_pos;
                            }
                            DragUpdateOutcome::TextMargins(vp.image_to_widget(new_pos))
                        }
                        TextBoxDrag::Resizing {
                            corner,
                            start_frame,
                            start_font_size,
                        } => {
                            let cur_text = s
                                .active_text
                                .as_ref()
                                .map(|e| e.text.clone())
                                .unwrap_or_default();
                            let (new_pos, new_font) = resize_text_from_corner(
                                corner,
                                start_frame,
                                start_font_size,
                                &cur_text,
                                clamped,
                                doc_w,
                                doc_h,
                            );
                            if let Some(edit) = s.active_text.as_mut() {
                                edit.pos = new_pos;
                                edit.font_size = new_font;
                            }
                            s.session.font_size = new_font;
                            DragUpdateOutcome::TextMargins(vp.image_to_widget(new_pos))
                        }
                        TextBoxDrag::Selecting { anchor_char } => {
                            let cur = s
                                .active_text
                                .as_ref()
                                .map(|e| text_char_index_at(e.pos, &e.text, e.font_size, img_pt))
                                .unwrap_or(anchor_char);
                            DragUpdateOutcome::TextSelectChars(anchor_char, cur)
                        }
                        TextBoxDrag::SelectResizingText {
                            idx,
                            corner,
                            start_frame,
                            start_font_size,
                            mut pushed_undo,
                        } => {
                            let text_str = match s.session.doc.annotations.get(idx) {
                                Some(Annotation::Text { text, .. }) => Some(text.clone()),
                                _ => None,
                            };
                            if let Some(text) = text_str {
                                let (new_pos, new_font) = resize_text_from_corner(
                                    corner,
                                    start_frame,
                                    start_font_size,
                                    &text,
                                    clamped,
                                    doc_w,
                                    doc_h,
                                );
                                if !pushed_undo {
                                    s.session.doc.begin_move_selected();
                                    pushed_undo = true;
                                }
                                let _ = s.session.doc.resize_selected_text(new_pos, new_font);
                                s.text_drag = TextBoxDrag::SelectResizingText {
                                    idx,
                                    corner,
                                    start_frame,
                                    start_font_size,
                                    pushed_undo,
                                };
                            }
                            DragUpdateOutcome::SelectResizedText
                        }
                        TextBoxDrag::None => {
                            if let Some(ocr) = s.ocr.as_mut() {
                                if let Some(orig) = ocr.drag_origin {
                                    let r = RectF::from_points(orig.0, orig.1, clamped.0, clamped.1);
                                    ocr.drag_rect = Some(r);
                                    ocr.selected = ocr.doc.words_in_rect(r);
                                }
                                DragUpdateOutcome::Ocr
                            } else {
                                let hit_tol = 8.0 / vp.scale;
                                DragUpdateOutcome::Core(s.session.pointer_move(img_pt, shift, hit_tol))
                            }
                        }
                    }
                };
                shw(wx, wy);
                match outcome {
                    DragUpdateOutcome::TextMargins(wpos) => {
                        tv_ref.set_margin_start(
                            (wpos.0 as i32).clamp(4, (da_ref.width() - 8).max(4)),
                        );
                        tv_ref.set_margin_top(
                            (wpos.1 as i32).clamp(4, (da_ref.height() - 8).max(4)),
                        );
                        da_ref.queue_draw();
                    }
                    DragUpdateOutcome::TextSelectChars(a, b) => {
                        let ia = tb_ref.iter_at_offset(a as i32);
                        let ib = tb_ref.iter_at_offset(b as i32);
                        tb_ref.select_range(&ib, &ia);
                    }
                    DragUpdateOutcome::SelectResizedText => {
                        da_ref.queue_draw();
                    }
                    DragUpdateOutcome::Ocr => {
                        da_ref.queue_draw();
                        (cb.on_state_changed)(false);
                    }
                    DragUpdateOutcome::Core(res) => {
                        if res.needs_redraw {
                            da_ref.queue_draw();
                        }
                        if let Some(crop) = res.crop_changed {
                            (cb.on_crop_changed)(Some(crop));
                        }
                    }
                }
            });
        }
        {
            let st = Rc::clone(&state);
            let da_ref = da.clone();
            let tv_ref = text_view.clone();
            let cb = callbacks.clone();

            drag.connect_drag_end(move |_, _, _| {
                enum DragEndOutcome {
                    ActiveTextEnded(Option<&'static str>),
                    SelectResizeEnded(bool, Option<&'static str>),
                    Ocr,
                    Core(snipv_core::PointerEventResult, Option<&'static str>),
                }
                let outcome = {
                    let mut s = st.borrow_mut();
                    let finished = std::mem::replace(&mut s.text_drag, TextBoxDrag::None);
                    match finished {
                        TextBoxDrag::Moving { .. }
                        | TextBoxDrag::Resizing { .. }
                        | TextBoxDrag::Selecting { .. } => {
                            let cursor = s.active_text.as_ref().zip(s.hover_img_pt).map(|(edit, pt)| {
                                let vp = viewport_for(&s, &da_ref);
                                let frame =
                                    measure_text_box_detached(edit.pos, &edit.text, edit.font_size);
                                cursor_for_text_zone(hit_text_frame(frame, pt, vp.scale), "text")
                            });
                            DragEndOutcome::ActiveTextEnded(cursor)
                        }
                        TextBoxDrag::SelectResizingText { pushed_undo, .. } => {
                            s.session.doc.end_move_selected();
                            DragEndOutcome::SelectResizeEnded(pushed_undo, Some("default"))
                        }
                        TextBoxDrag::None => {
                            if let Some(ocr) = s.ocr.as_mut() {
                                ocr.drag_origin = None;
                                ocr.drag_rect = None;
                                DragEndOutcome::Ocr
                            } else {
                                let res = s.session.pointer_up();
                                let restored_cursor = s.hover_img_pt.and_then(|pt| {
                                    let vp = viewport_for(&s, &da_ref);
                                    if s.session.tool == ToolKind::Select {
                                        if s.session
                                            .hit_selected_handle(pt, HANDLE_GRAB_PX / vp.scale)
                                            .is_some()
                                        {
                                            Some("move")
                                        } else if hit_dormant_text(
                                            &s.session.doc.annotations,
                                            pt,
                                            4.0 / vp.scale,
                                        )
                                        .is_some()
                                            || s.session
                                                .doc
                                                .annotations
                                                .iter()
                                                .rev()
                                                .any(|a| a.hit_test(pt, 8.0 / vp.scale))
                                        {
                                            Some("grab")
                                        } else {
                                            Some(cursor_for_tool(ToolKind::Select))
                                        }
                                    } else if tool_edits_shapes(s.session.tool) {
                                        let (c, next_hover) = shape_tool_hover(&s, &vp, pt);
                                        s.hovered_shape_idx = next_hover;
                                        Some(c)
                                    } else {
                                        None
                                    }
                                });
                                DragEndOutcome::Core(res, restored_cursor)
                            }
                        }
                    }
                };
                match outcome {
                    DragEndOutcome::ActiveTextEnded(c) => {
                        if let Some(name) = c {
                            da_ref.set_cursor_from_name(Some(name));
                        }
                        tv_ref.grab_focus();
                        da_ref.queue_draw();
                    }
                    DragEndOutcome::SelectResizeEnded(modified, c) => {
                        if let Some(name) = c {
                            da_ref.set_cursor_from_name(Some(name));
                        }
                        da_ref.queue_draw();
                        if modified {
                            (cb.on_state_changed)(true);
                        }
                    }
                    DragEndOutcome::Ocr => {
                        da_ref.queue_draw();
                        (cb.on_state_changed)(false);
                    }
                    DragEndOutcome::Core(res, restored_cursor) => {
                        if let Some(name) = restored_cursor {
                            da_ref.set_cursor_from_name(Some(name));
                        }
                        if res.needs_redraw || restored_cursor.is_some() {
                            da_ref.queue_draw();
                        }
                        if res.modified {
                            (cb.on_state_changed)(true);
                        }
                    }
                }
            });
        }
        da.add_controller(drag);

        // Middle-click drag panning
        let pan_start = Rc::new(RefCell::new((0.0, 0.0)));
        let pan_drag = gtk::GestureDrag::new();
        pan_drag.set_button(gdk::BUTTON_MIDDLE);
        {
            let st = Rc::clone(&state);
            let ps = Rc::clone(&pan_start);
            let da_ref = da.clone();
            pan_drag.connect_drag_begin(move |_, _, _| {
                da_ref.cancel_view_anim(&st);
                *ps.borrow_mut() = st.borrow().pan;
            });
        }
        {
            let st = Rc::clone(&state);
            let ps = Rc::clone(&pan_start);
            let da_ref = da.clone();
            pan_drag.connect_drag_update(move |_, dx, dy| {
                let orig = *ps.borrow();
                let w = da_ref.width().max(1) as f64;
                let h = da_ref.height().max(1) as f64;
                let mut s = st.borrow_mut();
                s.pan = (orig.0 + dx, orig.1 + dy);
                s.clamp_pan(w, h);
                drop(s);
                da_ref.queue_draw();
            });
        }
        da.add_controller(pan_drag);

        // Ctrl+Scroll zoom & two-finger touchpad / wheel pan (with kinetic deceleration)
        let scroll = gtk::EventControllerScroll::new(
            gtk::EventControllerScrollFlags::BOTH_AXES | gtk::EventControllerScrollFlags::KINETIC,
        );
        scroll.set_propagation_phase(gtk::PropagationPhase::Capture);
        {
            let st = Rc::clone(&state);
            let da_ref = da.clone();
            scroll.connect_scroll_begin(move |_| {
                da_ref.cancel_view_anim(&st);
            });
        }
        {
            let st = Rc::clone(&state);
            let da_ref = da.clone();
            let cb = callbacks.clone();
            let lpw = Rc::clone(&last_pointer_widget);
            let hw = hover_widget.clone();
            scroll.connect_scroll(move |ctrl, dx, dy| {
                da_ref.cancel_view_anim(&st);
                let mods = ctrl.current_event_state();
                let unit = ctrl.unit();
                let w = da_ref.width().max(1) as f64;
                let h = da_ref.height().max(1) as f64;
                if mods.contains(gdk::ModifierType::CONTROL_MASK) {
                    if dy.abs() < 1e-6 {
                        return glib::Propagation::Stop;
                    }
                    let factor = if unit == gdk::ScrollUnit::Surface {
                        (-dy / 140.0).exp().clamp(0.75, 1.35)
                    } else {
                        1.15_f64.powf(-dy).clamp(0.5, 2.0)
                    };
                    let focal = (*lpw.borrow()).unwrap_or((w * 0.5, h * 0.5));
                    {
                        let mut s = st.borrow_mut();
                        let next_z = s.zoom * factor;
                        s.set_zoom_around(next_z, focal, w, h);
                    }
                    hw.set_visible(false);
                    da_ref.queue_draw();
                    (cb.on_state_changed)(false);
                    return glib::Propagation::Stop;
                }
                let pan_moved = {
                    let mut s = st.borrow_mut();
                    let (max_px, max_py) = s.pan_limits(w, h);
                    if max_px > 0.5 || max_py > 0.5 {
                        if unit == gdk::ScrollUnit::Surface {
                            s.pan.0 -= dx;
                            s.pan.1 -= dy;
                        } else {
                            let step = 48.0;
                            if mods.contains(gdk::ModifierType::SHIFT_MASK) {
                                s.pan.0 -= dy * step;
                            } else {
                                s.pan.0 -= dx * step;
                                s.pan.1 -= dy * step;
                            }
                        }
                        s.clamp_pan(w, h);
                        true
                    } else {
                        false
                    }
                };
                if pan_moved {
                    da_ref.queue_draw();
                    return glib::Propagation::Stop;
                }
                glib::Propagation::Proceed
            });
        }
        {
            let st = Rc::clone(&state);
            let da_ref = da.clone();
            scroll.connect_decelerate(move |ctrl, vx, vy| {
                if !vx.is_finite() || !vy.is_finite() || vx.hypot(vy) < 25.0 {
                    return;
                }
                if ctrl.current_event_state().contains(gdk::ModifierType::CONTROL_MASK) {
                    return;
                }
                let w = da_ref.width().max(1) as f64;
                let h = da_ref.height().max(1) as f64;
                let can_inertia = {
                    let s = st.borrow();
                    if s.is_drawing() || s.is_animating_view {
                        false
                    } else {
                        let (max_px, max_py) = s.pan_limits(w, h);
                        max_px > 0.5 || max_py > 0.5
                    }
                };
                if can_inertia {
                    da_ref.start_pan_inertia(&st, -vx, -vy);
                }
            });
        }
        da.add_controller(scroll);

        // Two-finger touchpad / touchscreen pinch-to-zoom with rubber-banding and spring snapback
        #[derive(Clone, Copy)]
        struct PinchAnchor {
            z0: f64,
            anchor_img: (f64, f64),
            start_focal: (f64, f64),
        }
        let pinch_anchor: Rc<RefCell<Option<PinchAnchor>>> = Rc::new(RefCell::new(None));
        let zoom_gesture = gtk::GestureZoom::new();
        zoom_gesture.set_propagation_phase(gtk::PropagationPhase::Capture);
        {
            let st = Rc::clone(&state);
            let da_ref = da.clone();
            let pa = Rc::clone(&pinch_anchor);
            let lpw = Rc::clone(&last_pointer_widget);
            let hw = hover_widget.clone();
            zoom_gesture.connect_begin(move |g, _| {
                if st.borrow().is_drawing() {
                    return;
                }
                da_ref.cancel_view_anim(&st);
                g.set_state(gtk::EventSequenceState::Claimed);
                hw.set_visible(false);
                let w = da_ref.width().max(1) as f64;
                let h = da_ref.height().max(1) as f64;
                let focal = g
                    .bounding_box_center()
                    .or_else(|| *lpw.borrow())
                    .unwrap_or((w * 0.5, h * 0.5));
                let mut s = st.borrow_mut();
                let anchor_img = s.viewport(w, h).widget_to_image(focal);
                s.is_animating_view = true;
                *pa.borrow_mut() = Some(PinchAnchor {
                    z0: s.zoom,
                    anchor_img,
                    start_focal: focal,
                });
            });
        }
        {
            let st = Rc::clone(&state);
            let da_ref = da.clone();
            let cb = callbacks.clone();
            let pa = Rc::clone(&pinch_anchor);
            let lpw = Rc::clone(&last_pointer_widget);
            let hw = hover_widget.clone();
            zoom_gesture.connect_scale_changed(move |g, scale| {
                if !scale.is_finite() || scale <= 0.0 {
                    return;
                }
                let w = da_ref.width().max(1) as f64;
                let h = da_ref.height().max(1) as f64;
                let anchor = {
                    let mut anchor_guard = pa.borrow_mut();
                    if let Some(a) = *anchor_guard {
                        a
                    } else {
                        if st.borrow().is_drawing() {
                            return;
                        }
                        da_ref.cancel_view_anim(&st);
                        g.set_state(gtk::EventSequenceState::Claimed);
                        hw.set_visible(false);
                        let focal = g
                            .bounding_box_center()
                            .or_else(|| *lpw.borrow())
                            .unwrap_or((w * 0.5, h * 0.5));
                        let mut s = st.borrow_mut();
                        let anchor_img = s.viewport(w, h).widget_to_image(focal);
                        s.is_animating_view = true;
                        let a = PinchAnchor {
                            z0: s.zoom,
                            anchor_img,
                            start_focal: focal,
                        };
                        *anchor_guard = Some(a);
                        a
                    }
                };
                let live_focal = g.bounding_box_center().unwrap_or(anchor.start_focal);
                {
                    let mut s = st.borrow_mut();
                    let min_z = s.min_rest_zoom(w, h);
                    s.zoom = rubber_band_zoom(anchor.z0 * scale, min_z, MAX_REST_ZOOM);
                    s.pan = (0.0, 0.0);
                    let (wx_now, wy_now) = s.viewport(w, h).image_to_widget(anchor.anchor_img);
                    let raw_px = live_focal.0 - wx_now;
                    let raw_py = live_focal.1 - wy_now;
                    let (max_px, max_py) = s.pan_limits(w, h);
                    s.pan = (
                        rubber_band_axis(raw_px, max_px),
                        rubber_band_axis(raw_py, max_py),
                    );
                }
                da_ref.queue_draw();
                (cb.on_state_changed)(false);
            });
        }
        {
            let st = Rc::clone(&state);
            let da_ref = da.clone();
            let cb = callbacks.clone();
            let pa = Rc::clone(&pinch_anchor);
            let finish_pinch = Rc::new(move || {
                if pa.borrow_mut().take().is_none() {
                    return;
                }
                let w = da_ref.width().max(1) as f64;
                let h = da_ref.height().max(1) as f64;
                let (cur_z, cur_p, target_z, target_p) = {
                    let s = st.borrow();
                    let (tz, tp) = s.compute_pinch_snapback(w, h);
                    (s.zoom, s.pan, tz, tp)
                };
                if (target_z - cur_z).abs() > 1e-4
                    || (target_p.0 - cur_p.0).abs() > 0.5
                    || (target_p.1 - cur_p.1).abs() > 0.5
                {
                    da_ref.start_spring_snapback(
                        &st,
                        Rc::clone(&cb.on_state_changed),
                        target_z,
                        target_p,
                    );
                } else {
                    st.borrow_mut().is_animating_view = false;
                    da_ref.queue_draw();
                    (cb.on_state_changed)(false);
                }
            });
            let fp_end = Rc::clone(&finish_pinch);
            zoom_gesture.connect_end(move |_, _| fp_end());
            zoom_gesture.connect_cancel(move |_, _| finish_pinch());
        }
        da.add_controller(zoom_gesture);

        canvas
    }

    pub fn commit_pending_text(&self) {
        (self.commit_text_fn)();
    }

    pub fn begin_text_at_pending_and_insert(&self, ch: char) -> bool {
        let init = {
            let mut s = self.state.borrow_mut();
            if s.session.tool != ToolKind::Text || s.active_text.is_some() {
                return false;
            }
            let Some(clamped) = s.pending_text_pt.take() else {
                return false;
            };
            let vp = viewport_for(&s, &self.da);
            let f = s.session.font_size;
            let c = s.session.pen_color;
            let p = s.session.text_pill_bg;
            let pos = (
                clamp_safe(
                    clamped.0,
                    0.0,
                    (s.session.doc.width() as f64 - 8.0).max(0.0),
                ),
                clamp_safe(
                    (clamped.1 - f * 0.45).max(0.0),
                    0.0,
                    (s.session.doc.height() as f64 - 8.0).max(0.0),
                ),
            );
            let wpos = vp.image_to_widget(pos);
            let initial = ch.to_string();
            s.hovered_text_idx = None;
            s.text_drag = TextBoxDrag::None;
            s.active_text = Some(ActiveTextEdit {
                target: TextEditTarget::New,
                pos,
                color: c,
                font_size: f,
                pill_bg: p,
                text: initial.clone(),
                cursor_char: 1,
                selection: None,
                caret_visible: true,
            });
            (initial, wpos)
        };
        let (initial, wpos) = init;
        self.text_view
            .set_margin_start((wpos.0 as i32).clamp(4, (self.da.width() - 8).max(4)));
        self.text_view
            .set_margin_top((wpos.1 as i32).clamp(4, (self.da.height() - 8).max(4)));
        self.suppress_sync.set(true);
        self.text_buf.set_text(&initial);
        let end = self.text_buf.end_iter();
        self.text_buf.place_cursor(&end);
        self.suppress_sync.set(false);
        self.text_view.set_visible(true);
        self.text_view.grab_focus();
        (self.start_blink)();
        self.da.queue_draw();
        true
    }

    pub fn update_active_text_style(&self) {
        let updated = {
            let mut s = self.state.borrow_mut();
            let c = s.session.pen_color;
            let f = s.session.font_size;
            let p = s.session.text_pill_bg;
            if let Some(edit) = s.active_text.as_mut() {
                edit.color = c;
                edit.font_size = f;
                edit.pill_bg = p;
                true
            } else {
                false
            }
        };
        if updated {
            self.da.queue_draw();
        }
    }

    pub fn refocus_active_text(&self) {
        if self.state.borrow().active_text.is_some() {
            self.text_view.grab_focus();
        }
    }

    pub fn set_tool(&self, tool: ToolKind) {
        self.commit_pending_text();
        {
            let mut s = self.state.borrow_mut();
            s.pending_text_pt = None;
            s.hovered_shape_idx = None;
            s.session.set_tool(tool);
        }
        *self.hover_state.borrow_mut() = HoverOverlayState::Hidden;
        if self.hover_widget.is_visible() {
            self.hover_widget.set_visible(false);
        }
        self.da.set_cursor_from_name(Some(cursor_for_tool(tool)));
        self.da.queue_draw();
    }

    pub fn queue_draw(&self) {
        self.da.queue_draw();
    }

    pub fn zoom_by(&self, factor: f64) {
        self.da.cancel_view_anim(&self.state);
        let w = self.da.width().max(1) as f64;
        let h = self.da.height().max(1) as f64;
        {
            let mut s = self.state.borrow_mut();
            let mut next_z = s.zoom * factor;
            if (next_z - 1.0).abs() <= 0.04 {
                next_z = 1.0;
            }
            s.set_zoom_around(next_z, (w * 0.5, h * 0.5), w, h);
        }
        self.da.queue_draw();
    }

    pub fn zoom_percent(&self) -> i32 {
        self.state
            .borrow()
            .zoom_percent(self.da.width() as f64, self.da.height() as f64)
    }
}

fn drag_cursor_for(drag: &snipv_core::DragState) -> Option<&'static str> {
    match drag {
        snipv_core::DragState::Moving { .. } => Some("grabbing"),
        snipv_core::DragState::Reshaping { .. } => Some("move"),
        _ => None,
    }
}

fn shape_tool_hover(
    s: &CanvasState,
    vp: &ViewportTransform,
    img_pt: (f64, f64),
) -> (&'static str, Option<usize>) {
    let handle_tol = HANDLE_GRAB_PX / vp.scale;
    if s.session.hit_selected_handle(img_pt, handle_tol).is_some() {
        return ("move", None);
    }
    if let Some((idx, _, _)) = s.session.hit_matching_shape_handle(img_pt, handle_tol) {
        return (
            "move",
            (s.session.doc.selected != Some(idx)).then_some(idx),
        );
    }
    if let Some(idx) = s.session.hit_matching_shape(img_pt, 8.0 / vp.scale) {
        return (
            "grab",
            (s.session.doc.selected != Some(idx)).then_some(idx),
        );
    }
    (cursor_for_tool(s.session.tool), None)
}

fn cursor_for_tool(tool: ToolKind) -> &'static str {
    match tool {
        ToolKind::Select => "default",
        ToolKind::Text => "text",
        ToolKind::Eraser => "cell",
        ToolKind::Pen | ToolKind::Highlighter => "none",
        _ => "crosshair",
    }
}

const MIN_REST_ZOOM: f64 = 0.55;
const MAX_REST_ZOOM: f64 = 12.0;
const MIN_VISIBLE_LONG_SIDE: f64 = 240.0;
const SNAP_ONE_DETENT: f64 = 0.06;

/// Smooth logarithmic rubber-band resistance beyond `[min_z, max_z]`.
fn rubber_band_zoom(raw_zoom: f64, min_z: f64, max_z: f64) -> f64 {
    let raw = if raw_zoom.is_finite() {
        raw_zoom.max(1e-4)
    } else {
        1.0
    };
    if raw < min_z {
        const BAND_LO: f64 = 0.30;
        let over = (min_z / raw).ln();
        let damped = BAND_LO * (1.0 - (-over / BAND_LO).exp());
        min_z * (-damped).exp()
    } else if raw > max_z {
        const BAND_HI: f64 = 0.28;
        let over = (raw / max_z).ln();
        let damped = BAND_HI * (1.0 - (-over / BAND_HI).exp());
        max_z * damped.exp()
    } else {
        raw
    }
}

/// Soft rubber-band pan displacement beyond `[-limit, limit]`.
fn rubber_band_axis(val: f64, limit: f64) -> f64 {
    let limit = limit.max(0.0);
    let abs = val.abs();
    if abs <= limit {
        val
    } else {
        const PAN_SLACK: f64 = 72.0;
        val.signum() * (limit + PAN_SLACK * (1.0 - (-(abs - limit) / PAN_SLACK).exp()))
    }
}

fn viewport_for(s: &CanvasState, da: &CanvasView) -> ViewportTransform {
    s.viewport(da.width() as f64, da.height() as f64)
}

fn paint_hover_widget(cr: &cairo::Context, state: &HoverOverlayState) {
    match state {
        HoverOverlayState::Hidden => {}
        HoverOverlayState::PenTip {
            cx,
            cy,
            radius,
            color,
            alpha,
        } => {
            cr.arc(*cx, *cy, *radius, 0.0, std::f64::consts::TAU);
            cr.set_source_rgba(color.r, color.g, color.b, *alpha);
            let _ = cr.fill_preserve();
            cr.set_line_width(2.5);
            cr.set_source_rgba(0.0, 0.0, 0.0, 0.35);
            let _ = cr.stroke_preserve();
            cr.set_line_width(1.0);
            cr.set_source_rgba(1.0, 1.0, 1.0, 0.95);
            let _ = cr.stroke();
        }
        HoverOverlayState::Loupe { r, g, b, hex } => {
            trace_rounded_rect(cr, 2.0, 2.0, 98.0, 28.0, 8.0);
            cr.set_source_rgba(0.08, 0.09, 0.13, 0.92);
            let _ = cr.fill_preserve();
            cr.set_line_width(1.0);
            cr.set_source_rgba(1.0, 1.0, 1.0, 0.2);
            let _ = cr.stroke();

            cr.set_source_rgb(*r as f64 / 255.0, *g as f64 / 255.0, *b as f64 / 255.0);
            cr.arc(17.0, 16.0, 7.0, 0.0, std::f64::consts::TAU);
            let _ = cr.fill_preserve();
            cr.set_line_width(1.2);
            cr.set_source_rgba(1.0, 1.0, 1.0, 0.85);
            let _ = cr.stroke();

            cr.select_font_face(
                "Monospace",
                cairo::FontSlant::Normal,
                cairo::FontWeight::Bold,
            );
            cr.set_font_size(11.5);
            cr.move_to(30.0, 20.0);
            cr.set_source_rgb(0.96, 0.97, 0.99);
            let _ = cr.show_text(hex);
        }
    }
}

fn live_redaction_patch(baked: &RgbaBuffer, ann: &Annotation) -> Option<(RgbaBuffer, RectI)> {
    let (rect, is_pixelate, strength) = match ann {
        Annotation::Blur { rect, radius } => (rect.to_rect_i(), false, *radius),
        Annotation::Pixelate { rect, block_size } => (rect.to_rect_i(), true, *block_size),
        _ => return None,
    };
    let r = rect.clamp_to(baked.width, baked.height);
    if r.w < 1 || r.h < 1 {
        return None;
    }
    let mut patch = crop_rgba(baked, r);
    let local = RectI::new(0, 0, r.w, r.h);
    if is_pixelate {
        pixelate_region(&mut patch, local, strength);
    } else {
        box_blur_region(&mut patch, local, strength);
    }
    Some((patch, r))
}

fn cursor_for_handle(h: CropHandle) -> &'static str {
    match h {
        CropHandle::Nw => "nw-resize",
        CropHandle::N => "n-resize",
        CropHandle::Ne => "ne-resize",
        CropHandle::E => "e-resize",
        CropHandle::Se => "se-resize",
        CropHandle::S => "s-resize",
        CropHandle::Sw => "sw-resize",
        CropHandle::W => "w-resize",
        CropHandle::Move => "grab",
        CropHandle::None => "crosshair",
    }
}

fn border_key(b: Option<BorderStyle>) -> Option<(u32, [u8; 4])> {
    b.map(|s| {
        (
            s.width,
            [
                (s.color.r.clamp(0.0, 1.0) * 255.0).round() as u8,
                (s.color.g.clamp(0.0, 1.0) * 255.0).round() as u8,
                (s.color.b.clamp(0.0, 1.0) * 255.0).round() as u8,
                (s.color.a.clamp(0.0, 1.0) * 255.0).round() as u8,
            ],
        )
    })
}

fn layer_state_keys(s: &CanvasState) -> (Option<usize>, Option<usize>, Option<usize>, Option<(u32, [u8; 4])>) {
    let exclude_idx = s.session.active_redaction_drag_index();
    let active_edit_idx = s.active_text.as_ref().and_then(|e| match e.target {
        TextEditTarget::Edit(i) => Some(i),
        TextEditTarget::New => None,
    });
    let selected_non_text = if s.session.tool == ToolKind::Select {
        s.session.doc.selected.filter(|&idx| {
            s.session.doc.annotations.get(idx).is_some_and(|a| {
                a.handles().is_empty() && !matches!(a, Annotation::Text { .. })
            })
        })
    } else {
        None
    };
    (exclude_idx, active_edit_idx, selected_non_text, border_key(s.border))
}

fn ann_layers_gsk(
    s: &CanvasState,
    baked: &RgbaBuffer,
    dev_w: u32,
    dev_h: u32,
) -> (Option<gdk::Texture>, Option<gdk::Texture>) {
    let dev_w = dev_w.clamp(1, 4096) as i32;
    let dev_h = dev_h.clamp(1, 4096) as i32;
    let (exclude_idx, active_edit_idx, selected_non_text, bkey) = layer_state_keys(s);
    let doc_len = s.session.doc.annotations.len();

    let mut cache = s.ann_cache.borrow_mut();
    let ann_rev = if let Some(prev) = cache.as_ref() {
        if exclude_idx.is_some()
            && prev.key.exclude_idx == exclude_idx
            && prev.key.annotations_len == doc_len
            && prev.key.base_rev == s.session.doc.base_rev()
        {
            prev.key.annotations_rev
        } else {
            s.session.doc.annotations_rev()
        }
    } else {
        s.session.doc.annotations_rev()
    };

    let key = AnnLayerKey {
        base_rev: s.session.doc.base_rev(),
        exclude_idx,
        annotations_rev: ann_rev,
        annotations_len: doc_len,
        active_edit_idx,
        selected_non_text,
        border: bkey,
        dev_w,
        dev_h,
    };
    if let Some(c) = cache.as_ref() {
        if c.key == key {
            return (c.ink_tex.clone(), c.hl_tex.clone());
        }
    }

    let doc_w = (s.session.doc.width() as f64).max(1.0);
    let doc_h = (s.session.doc.height() as f64).max(1.0);
    let sx = dev_w as f64 / doc_w;
    let sy = dev_h as f64 / doc_h;

    let mut has_hl = false;
    let mut has_ink = s.border.is_some();
    for (idx, ann) in s.session.doc.annotations.iter().enumerate() {
        if active_edit_idx == Some(idx) || exclude_idx == Some(idx) {
            continue;
        }
        match ann {
            Annotation::Highlighter { points, .. }
                if is_light_bg_highlighter(Some(baked), points) =>
            {
                has_hl = true;
            }
            Annotation::Blur { .. } | Annotation::Pixelate { .. } => {}
            _ => {
                has_ink = true;
            }
        }
    }

    let hl_tex = if has_hl {
        cairo::ImageSurface::create(cairo::Format::ARgb32, dev_w, dev_h)
            .ok()
            .and_then(|mut surf| {
                if let Ok(cr) = cairo::Context::new(&surf) {
                    cr.scale(sx, sy);
                    for (idx, ann) in s.session.doc.annotations.iter().enumerate() {
                        if active_edit_idx == Some(idx) || exclude_idx == Some(idx) {
                            continue;
                        }
                        if let Annotation::Highlighter { points, color, width } = ann {
                            if is_light_bg_highlighter(Some(baked), points) {
                                paint_highlighter_mask(&cr, points, *color, *width);
                            }
                        }
                    }
                }
                cairo_surface_to_memory_texture(&mut surf)
            })
    } else {
        None
    };

    let ink_tex = if has_ink {
        cairo::ImageSurface::create(cairo::Format::ARgb32, dev_w, dev_h)
            .ok()
            .and_then(|mut surf| {
                if let Ok(cr) = cairo::Context::new(&surf) {
                    cr.scale(sx, sy);
                    for (idx, ann) in s.session.doc.annotations.iter().enumerate() {
                        if active_edit_idx == Some(idx) || exclude_idx == Some(idx) {
                            continue;
                        }
                        if let Annotation::Highlighter { points, .. } = ann {
                            if is_light_bg_highlighter(Some(baked), points) {
                                continue;
                            }
                        }
                        let show_sel = selected_non_text == Some(idx);
                        let _ = paint_annotation(&cr, ann, show_sel, Some(baked));
                    }
                    if let Some(border) = s.border {
                        paint_border(&cr, doc_w, doc_h, border);
                    }
                }
                cairo_surface_to_memory_texture(&mut surf)
            })
    } else {
        None
    };

    *cache = Some(AnnLayerCache {
        key,
        ink_tex: ink_tex.clone(),
        hl_tex: hl_tex.clone(),
    });
    (ink_tex, hl_tex)
}

fn tight_img_widget_rect(
    r: RectF,
    pad: f64,
    vp: &ViewportTransform,
    clip_bounds: (f64, f64, f64, f64),
) -> Option<(graphene::Rect, RectF)> {
    let (wx0, wy0) = vp.image_to_widget((r.x, r.y));
    let (wx1, wy1) = vp.image_to_widget((r.x + r.w, r.y + r.h));
    let x0 = (wx0.min(wx1) - pad).max(clip_bounds.0);
    let y0 = (wy0.min(wy1) - pad).max(clip_bounds.1);
    let x1 = (wx0.max(wx1) + pad).min(clip_bounds.0 + clip_bounds.2);
    let y1 = (wy0.max(wy1) + pad).min(clip_bounds.1 + clip_bounds.3);
    if x1 <= x0 || y1 <= y0 {
        return None;
    }
    Some((
        graphene::Rect::new(x0 as f32, y0 as f32, (x1 - x0) as f32, (y1 - y0) as f32),
        RectF {
            x: x0,
            y: y0,
            w: x1 - x0,
            h: y1 - y0,
        },
    ))
}

pub(crate) fn snap_rect_to_surface_pixels(
    ix: f64,
    iy: f64,
    iw: f64,
    ih: f64,
    ds: f64,
    surf_origin: (f64, f64),
) -> (f64, f64, f64, f64, u32, u32) {
    let ds = ds.max(0.25);
    let snapped_ix = ((surf_origin.0 + ix) * ds).round() / ds - surf_origin.0;
    let snapped_iy = ((surf_origin.1 + iy) * ds).round() / ds - surf_origin.1;
    let dev_w = (iw * ds).round().clamp(1.0, 16384.0) as u32;
    let dev_h = (ih * ds).round().clamp(1.0, 16384.0) as u32;
    let snapped_iw = dev_w as f64 / ds;
    let snapped_ih = dev_h as f64 / ds;
    (snapped_ix, snapped_iy, snapped_iw, snapped_ih, dev_w, dev_h)
}

fn snapshot_canvas(
    snapshot: &gtk::Snapshot,
    s: &CanvasState,
    widget_w: f64,
    widget_h: f64,
    surf_origin: (f64, f64),
) -> Option<(ScaledBaseKey, Rc<RgbaBuffer>)> {
    let vp = s.viewport(widget_w, widget_h);
    let (ix, iy, iw, ih) = vp.image_rect_on_widget();
    let ds = s.device_scale.max(0.25);
    let (snapped_ix, snapped_iy, snapped_iw, snapped_ih, dev_w, dev_h) =
        snap_rect_to_surface_pixels(ix, iy, iw, ih, ds, surf_origin);
    let img_rect = graphene::Rect::new(
        snapped_ix as f32,
        snapped_iy as f32,
        snapped_iw as f32,
        snapped_ih as f32,
    );
    let ds_f32 = ds as f32;
    let inv_ds = 1.0_f32 / ds_f32;
    let phys_ix = (snapped_ix * ds) as f32;
    let phys_iy = (snapped_iy * ds) as f32;
    let phys_rect = graphene::Rect::new(phys_ix, phys_iy, dev_w as f32, dev_h as f32);
    let append_tex_phys =
        |sp: &gtk::Snapshot, tex: &gdk::Texture, filter: gsk::ScalingFilter, r: &graphene::Rect| {
            sp.save();
            sp.scale(inv_ds, inv_ds);
            sp.append_scaled_texture(tex, filter, r);
            sp.restore();
        };

    // GPU-accelerated drop shadow only when padding/aspect leaves empty canvas around the photo
    if snapped_ix > 0.5
        || snapped_iy > 0.5
        || snapped_iw < widget_w - 1.0
        || snapped_ih < widget_h - 1.0
    {
        let shadow_rrect = gsk::RoundedRect::from_rect(img_rect, 1.0);
        snapshot.append_outset_shadow(
            &shadow_rrect,
            &gdk::RGBA::new(0.0, 0.0, 0.0, 0.24),
            0.0,
            5.0,
            0.0,
            14.0,
        );
    }

    let exclude_idx = s.session.active_redaction_drag_index();
    let (baked, baked_tex, has_transparency) = s.baked_for_gsk(exclude_idx);
    let (ink_tex, hl_tex) = ann_layers_gsk(s, &baked, dev_w, dev_h);

    let phys_scale = (dev_w as f64 / (baked.width.max(1) as f64))
        .min(dev_h as f64 / (baked.height.max(1) as f64));
    let is_exact_native = dev_w == baked.width && dev_h == baked.height;
    let is_downscaled = dev_w < baked.width || dev_h < baked.height;

    let mut pending_lanczos: Option<(ScaledBaseKey, Rc<RgbaBuffer>)> = None;
    let cached_scaled_tex = if is_downscaled && exclude_idx.is_none() {
        let key = ScaledBaseKey {
            base_rev: s.session.doc.base_rev(),
            redactions: redaction_keys_excluding(&s.session.doc.annotations, None),
            dev_w,
            dev_h,
        };
        let hit = s
            .scaled_base_cache
            .borrow()
            .as_ref()
            .filter(|c| c.key == key)
            .map(|c| c.texture.clone());
        if hit.is_none() && dev_w <= 4096 && dev_h <= 4096 && !s.is_animating_view {
            pending_lanczos = Some((key, Rc::clone(&baked)));
        }
        hit
    } else {
        None
    };

    let patch_filter = if phys_scale >= 4.0 {
        gsk::ScalingFilter::Nearest
    } else if phys_scale >= 0.55 {
        gsk::ScalingFilter::Linear
    } else {
        gsk::ScalingFilter::Trilinear
    };

    let live_hl_is_multiply = matches!(
        &s.session.preview,
        Some(Annotation::Highlighter { points, .. }) if is_light_bg_highlighter(Some(&baked), points)
    );

    snapshot.push_clip(&img_rect);

    // Checkerboard only when the photo actually has transparency (e.g. freeform crop), via GPU repeat
    if has_transparency {
        snapshot.append_color(&gdk::RGBA::new(0.16, 0.17, 0.21, 1.0), &img_rect);
        let tile = graphene::Rect::new(snapped_ix as f32, snapped_iy as f32, 20.0, 20.0);
        let c2 = gdk::RGBA::new(0.22, 0.23, 0.28, 1.0);
        snapshot.push_repeat(&img_rect, Some(&tile));
        snapshot.append_color(
            &c2,
            &graphene::Rect::new(snapped_ix as f32, snapped_iy as f32, 10.0, 10.0),
        );
        snapshot.append_color(
            &c2,
            &graphene::Rect::new(snapped_ix as f32 + 10.0, snapped_iy as f32 + 10.0, 10.0, 10.0),
        );
        snapshot.pop();
    }

    let append_base_and_layers = |snap: &gtk::Snapshot| {
        let sx = dev_w as f64 / (baked.width.max(1) as f64);
        let sy = dev_h as f64 / (baked.height.max(1) as f64);
        let append_photo_and_drag_patch = |sp: &gtk::Snapshot| {
            if is_exact_native {
                append_tex_phys(sp, &baked_tex, gsk::ScalingFilter::Linear, &phys_rect);
            } else if let Some(ref sharp_tex) = cached_scaled_tex {
                append_tex_phys(sp, sharp_tex, gsk::ScalingFilter::Linear, &phys_rect);
            } else {
                append_tex_phys(sp, &baked_tex, patch_filter, &phys_rect);
            }
            if let Some(idx) = exclude_idx {
                if let Some(ann) = s.session.doc.annotations.get(idx) {
                    if let Some((patch, r)) = live_redaction_patch(&baked, ann) {
                        let ptex = rgba_to_gdk_texture(&patch);
                        let prect_phys = graphene::Rect::new(
                            phys_ix + (r.x as f64 * sx) as f32,
                            phys_iy + (r.y as f64 * sy) as f32,
                            (r.w as f64 * sx) as f32,
                            (r.h as f64 * sy) as f32,
                        );
                        append_tex_phys(sp, &ptex, patch_filter, &prect_phys);
                    }
                }
            }
            if let Some(prev) = &s.session.preview {
                if let Some((patch, r)) = live_redaction_patch(&baked, prev) {
                    let ptex = rgba_to_gdk_texture(&patch);
                    let prect_phys = graphene::Rect::new(
                        phys_ix + (r.x as f64 * sx) as f32,
                        phys_iy + (r.y as f64 * sy) as f32,
                        (r.w as f64 * sx) as f32,
                        (r.h as f64 * sy) as f32,
                    );
                    append_tex_phys(sp, &ptex, patch_filter, &prect_phys);
                    if let Some((cb, _)) = tight_img_widget_rect(
                        RectF {
                            x: r.x as f64,
                            y: r.y as f64,
                            w: r.w as f64,
                            h: r.h as f64,
                        },
                        4.0,
                        &vp,
                        (snapped_ix, snapped_iy, snapped_iw, snapped_ih),
                    ) {
                        let cr = sp.append_cairo(&cb);
                        cr.translate(snapped_ix, snapped_iy);
                        cr.scale(vp.scale, vp.scale);
                        cr.set_line_width(1.0 / vp.scale);
                        cr.set_dash(&[4.0 / vp.scale, 3.0 / vp.scale], 0.0);
                        cr.set_source_rgba(1.0, 1.0, 1.0, 0.85);
                        cr.rectangle(r.x as f64, r.y as f64, r.w as f64, r.h as f64);
                        let _ = cr.stroke();
                    }
                }
            }
        };

        if let Some(hl) = &hl_tex {
            snap.push_blend(gsk::BlendMode::Multiply);
            append_photo_and_drag_patch(snap);
            snap.pop();
            append_tex_phys(snap, hl, gsk::ScalingFilter::Linear, &phys_rect);
            snap.pop();
        } else {
            append_photo_and_drag_patch(snap);
        }

        if let Some(ink) = &ink_tex {
            append_tex_phys(snap, ink, gsk::ScalingFilter::Linear, &phys_rect);
        }
    };

    if live_hl_is_multiply {
        if let Some(Annotation::Highlighter { points, color, width }) = &s.session.preview {
            let mut bb = s.session.preview.as_ref().unwrap().bounding_box();
            bb.w += width;
            bb.h += width;
            snapshot.push_blend(gsk::BlendMode::Multiply);
            append_base_and_layers(snapshot);
            snapshot.pop();
            if let Some((crect, _)) = tight_img_widget_rect(
                bb,
                OVERLAY_PAD_PX,
                &vp,
                (snapped_ix, snapped_iy, snapped_iw, snapped_ih),
            ) {
                let cr = snapshot.append_cairo(&crect);
                cr.translate(snapped_ix, snapped_iy);
                cr.scale(vp.scale, vp.scale);
                paint_highlighter_mask(&cr, points, *color, *width);
            }
            snapshot.pop();
        }
    } else {
        append_base_and_layers(snapshot);
        if let Some(prev) = &s.session.preview {
            if !matches!(prev, Annotation::Blur { .. } | Annotation::Pixelate { .. }) {
                if let Some((crect, _)) = tight_img_widget_rect(
                    prev.bounding_box(),
                    OVERLAY_PAD_PX,
                    &vp,
                    (snapped_ix, snapped_iy, snapped_iw, snapped_ih),
                ) {
                    let cr = snapshot.append_cairo(&crect);
                    cr.translate(snapped_ix, snapped_iy);
                    cr.scale(vp.scale, vp.scale);
                    let _ = paint_annotation(&cr, prev, false, Some(&baked));
                }
            }
        }
    }

    if let Some(edit) = &s.active_text {
        let frame = measure_text_box_detached(edit.pos, &edit.text, edit.font_size);
        if let Some((crect, _)) = tight_img_widget_rect(
            frame,
            OVERLAY_PAD_PX,
            &vp,
            (snapped_ix, snapped_iy, snapped_iw, snapped_ih),
        ) {
            let cr = snapshot.append_cairo(&crect);
            cr.translate(snapped_ix, snapped_iy);
            cr.scale(vp.scale, vp.scale);
            draw_live_text_overlay(&cr, edit, vp.scale);
        }
    }

    if let Some(ocr) = &s.ocr {
        let cr = snapshot.append_cairo(&img_rect);
        cr.translate(snapped_ix, snapped_iy);
        cr.scale(vp.scale, vp.scale);
        paint_ocr_overlay(&cr, ocr, vp.scale);
    }

    snapshot.pop(); // end img_rect clip

    // Selection handles, active text frame, or crop guides (skipped completely when idle!)
    let handles = s.session.visible_handles();
    let has_text_chrome = s.active_text.is_some()
        || (s.session.tool == ToolKind::Select
            && s.session
                .doc
                .selected
                .and_then(|i| s.session.doc.annotations.get(i))
                .is_some_and(|a| matches!(a, Annotation::Text { .. })))
        || s.hovered_text_idx.is_some();
    let has_hovered_shape = s.hovered_shape_idx.is_some() && !s.session.is_interacting();
    let has_crop = s.session.tool == ToolKind::Crop && s.session.crop_rect.is_some();

    if !handles.is_empty() || has_text_chrome || has_hovered_shape || has_crop {
        let full = graphene::Rect::new(0.0, 0.0, widget_w as f32, widget_h as f32);
        let cr = snapshot.append_cairo(&full);
        paint_widget_overlays(
            &cr,
            s,
            &vp,
            &handles,
            (snapped_ix, snapped_iy, snapped_iw, snapped_ih),
        );
    }
    pending_lanczos
}

fn paint_ocr_overlay(cr: &cairo::Context, ocr: &OcrOverlayState, vp_scale: f64) {
    for (i, w) in ocr.doc.words.iter().enumerate() {
        let is_sel = ocr.selected.contains(&i);
        trace_rounded_rect(
            cr,
            w.rect.x - 2.0,
            w.rect.y - 2.0,
            w.rect.w + 4.0,
            w.rect.h + 4.0,
            4.0,
        );
        if is_sel {
            cr.set_source_rgba(0.24, 0.49, 0.94, 0.36);
            let _ = cr.fill_preserve();
            cr.set_line_width(1.5 / vp_scale.max(0.5));
            cr.set_source_rgba(0.24, 0.49, 0.94, 0.92);
            let _ = cr.stroke();
        } else {
            cr.set_source_rgba(0.24, 0.49, 0.94, 0.14);
            let _ = cr.fill_preserve();
            cr.set_line_width(1.0 / vp_scale.max(0.5));
            cr.set_source_rgba(0.24, 0.49, 0.94, 0.42);
            let _ = cr.stroke();
        }
    }
    if let Some(dr) = ocr.drag_rect {
        cr.set_source_rgba(0.24, 0.49, 0.94, 0.14);
        cr.rectangle(dr.x, dr.y, dr.w, dr.h);
        let _ = cr.fill_preserve();
        cr.set_line_width(1.5 / vp_scale.max(0.5));
        cr.set_source_rgba(0.24, 0.49, 0.94, 0.85);
        let _ = cr.stroke();
    }
}

fn paint_widget_overlays(
    cr: &cairo::Context,
    s: &CanvasState,
    vp: &ViewportTransform,
    handles: &[(f64, f64)],
    img_bounds: (f64, f64, f64, f64),
) {
    let (ix, iy, iw, ih) = img_bounds;

    // Grab-handles on the selected shape
    for &(hx, hy) in handles {
        let (wx, wy) = vp.image_to_widget((hx, hy));
        cr.arc(wx, wy, 5.5, 0.0, std::f64::consts::TAU);
        cr.set_source_rgba(1.0, 1.0, 1.0, 1.0);
        let _ = cr.fill_preserve();
        cr.set_line_width(2.0);
        cr.set_source_rgba(0.15, 0.39, 0.92, 1.0);
        let _ = cr.stroke();
    }

    // Subtle preview handles when hovering an unselected matching shape so users immediately see
    // they can click or drag it without leaving the active shape tool
    if !s.session.is_interacting() {
        if let Some(hidx) = s.hovered_shape_idx {
            if s.session.doc.selected != Some(hidx) {
                if let Some(ann) = s.session.doc.annotations.get(hidx) {
                    for (hx, hy) in ann.handles() {
                        let (wx, wy) = vp.image_to_widget((hx, hy));
                        cr.arc(wx, wy, 4.5, 0.0, std::f64::consts::TAU);
                        cr.set_source_rgba(1.0, 1.0, 1.0, 0.80);
                        let _ = cr.fill_preserve();
                        cr.set_line_width(1.5);
                        cr.set_source_rgba(0.15, 0.39, 0.92, 0.72);
                        let _ = cr.stroke();
                    }
                }
            }
        }
    }

    // Active / selected / hovered text layer frame & handles
    if let Some(edit) = &s.active_text {
        let frame = measure_text_box_detached(edit.pos, &edit.text, edit.font_size);
        draw_text_frame_widget(cr, vp, frame, true, true);
    } else if s.session.tool == ToolKind::Select {
        if let Some(idx) = s.session.doc.selected {
            if let Some(Annotation::Text { pos, text, font_size, .. }) =
                s.session.doc.annotations.get(idx)
            {
                let frame = measure_text_box_detached(*pos, text, *font_size);
                draw_text_frame_widget(cr, vp, frame, true, false);
            }
        }
    }
    if let Some(hidx) = s.hovered_text_idx {
        let editing_this =
            matches!(&s.active_text, Some(edit) if edit.target == TextEditTarget::Edit(hidx));
        let selected_this =
            s.session.tool == ToolKind::Select && s.session.doc.selected == Some(hidx);
        if !editing_this && !selected_this {
            if let Some(Annotation::Text { pos, text, font_size, .. }) =
                s.session.doc.annotations.get(hidx)
            {
                let frame = measure_text_box_detached(*pos, text, *font_size);
                draw_text_hover_outline(cr, vp, frame);
            }
        }
    }

    // Active crop overlay with 8 Windows-style handles & crisp rule-of-thirds guides
    if s.session.tool == ToolKind::Crop {
        if let Some(crop) = s.session.crop_rect {
            let (cx0, cy0) = vp.image_to_widget((crop.x as f64, crop.y as f64));
            let (cx1, cy1) = vp.image_to_widget((crop.right() as f64, crop.bottom() as f64));
            let cw = cx1 - cx0;
            let ch = cy1 - cy0;

            cr.set_source_rgba(0.0, 0.0, 0.0, 0.52);
            cr.rectangle(ix, iy, iw, (cy0 - iy).max(0.0));
            cr.rectangle(ix, cy1, iw, (iy + ih - cy1).max(0.0));
            cr.rectangle(ix, cy0, (cx0 - ix).max(0.0), ch);
            cr.rectangle(cx1, cy0, (ix + iw - cx1).max(0.0), ch);
            let _ = cr.fill();

            for (lw, rgba) in [(2.0, (0.0, 0.0, 0.0, 0.24)), (1.0, (1.0, 1.0, 1.0, 0.58))] {
                cr.set_line_width(lw);
                cr.set_source_rgba(rgba.0, rgba.1, rgba.2, rgba.3);
                cr.set_dash(&[4.0, 4.0], 0.0);
                for k in [1.0 / 3.0, 2.0 / 3.0] {
                    cr.move_to(cx0 + cw * k, cy0);
                    cr.line_to(cx0 + cw * k, cy1);
                    cr.move_to(cx0, cy0 + ch * k);
                    cr.line_to(cx1, cy0 + ch * k);
                }
                let _ = cr.stroke();
            }
            cr.set_dash(&[], 0.0);

            let bx0 = if (cx0 - ix).abs() < 1.5 { ix + 1.0 } else { cx0 };
            let by0 = if (cy0 - iy).abs() < 1.5 { iy + 1.0 } else { cy0 };
            let bx1 = if (cx1 - (ix + iw)).abs() < 1.5 {
                ix + iw - 1.0
            } else {
                cx1
            };
            let by1 = if (cy1 - (iy + ih)).abs() < 1.5 {
                iy + ih - 1.0
            } else {
                cy1
            };
            cr.set_line_width(2.0);
            cr.set_source_rgba(0.38, 0.65, 0.98, 0.98);
            cr.rectangle(bx0, by0, (bx1 - bx0).max(1.0), (by1 - by0).max(1.0));
            let _ = cr.stroke();

            let xm = cx0 + cw * 0.5;
            let ym = cy0 + ch * 0.5;
            let max_hx = (ix + iw - 6.5).max(ix + 6.5);
            let max_hy = (iy + ih - 6.5).max(iy + 6.5);
            for (hx, hy) in [
                (cx0, cy0),
                (xm, cy0),
                (cx1, cy0),
                (cx1, ym),
                (cx1, cy1),
                (xm, cy1),
                (cx0, cy1),
                (cx0, ym),
            ] {
                let hx = hx.clamp(ix + 6.5, max_hx);
                let hy = hy.clamp(iy + 6.5, max_hy);
                cr.set_source_rgba(1.0, 1.0, 1.0, 1.0);
                cr.arc(hx, hy, 5.5, 0.0, std::f64::consts::TAU);
                let _ = cr.fill_preserve();
                cr.set_line_width(2.0);
                cr.set_source_rgba(0.15, 0.39, 0.92, 1.0);
                let _ = cr.stroke();
            }
        }
    }
}

/// Cached CPU / Cairo renderer (fast O(viewport) steady-state blits for benchmarks & fallback).
#[cfg(test)]
pub fn draw_canvas(cr: &cairo::Context, s: &CanvasState, widget_w: f64, widget_h: f64) {
    let vp = s.viewport(widget_w, widget_h);
    let (ix, iy, iw, ih) = vp.image_rect_on_widget();
    let ds = s.device_scale.max(0.25);
    let dev_w = (widget_w * ds).ceil().max(1.0) as i32;
    let dev_h = (widget_h * ds).ceil().max(1.0) as i32;
    let (exclude_idx, active_edit_idx, selected_non_text, bkey) = layer_state_keys(s);
    let doc_len = s.session.doc.annotations.len();

    let baked_pair = s.baked_for(exclude_idx);
    let Some((baked, Some(surf), _, has_transparency)) = &baked_pair else {
        return;
    };

    let cached_surface = {
        let mut cache = s.vp_cairo_cache.borrow_mut();
        let ann_rev = if let Some(prev) = cache.as_ref() {
            if exclude_idx.is_some()
                && prev.key.exclude_idx == exclude_idx
                && prev.key.annotations_len == doc_len
                && prev.key.base_rev == s.session.doc.base_rev()
            {
                prev.key.annotations_rev
            } else {
                s.session.doc.annotations_rev()
            }
        } else {
            s.session.doc.annotations_rev()
        };
        let key = ViewportCairoKey {
            base_rev: s.session.doc.base_rev(),
            exclude_idx,
            annotations_rev: ann_rev,
            annotations_len: doc_len,
            active_edit_idx,
            selected_non_text,
            border: bkey,
            dev_w,
            dev_h,
            scale_bits: vp.scale.to_bits(),
            ix_bits: ix.to_bits(),
            iy_bits: iy.to_bits(),
            ds_bits: ds.to_bits(),
        };
        let hit = cache.as_ref().filter(|c| c.key == key).map(|c| c.surface.clone());
        if let Some(s_hit) = hit {
            s_hit
        } else {
            let Ok(bg_surf) = cairo::ImageSurface::create(cairo::Format::ARgb32, dev_w, dev_h) else {
                return;
            };
            bg_surf.set_device_scale(ds, ds);
            if let Ok(bcr) = cairo::Context::new(&bg_surf) {
                // Soft drop shadow clipped to outer ring only (inner opaque photo excluded via EvenOdd)
                let _ = bcr.save();
                bcr.set_fill_rule(cairo::FillRule::EvenOdd);
                bcr.rectangle(0.0, 0.0, widget_w, widget_h);
                bcr.rectangle(ix, iy, iw, ih);
                bcr.clip();
                bcr.set_fill_rule(cairo::FillRule::Winding);
                for i in 1..=12 {
                    let grow = i as f64 * 1.5;
                    trace_rounded_rect(
                        &bcr,
                        ix - grow,
                        iy - grow + 3.0 + grow * 0.25,
                        iw + grow * 2.0,
                        ih + grow * 2.0,
                        grow + 1.0,
                    );
                    bcr.set_source_rgba(0.0, 0.0, 0.0, 0.016);
                    let _ = bcr.fill();
                }
                let _ = bcr.restore();

                let _ = bcr.save();
                bcr.rectangle(ix, iy, iw, ih);
                bcr.clip();
                if *has_transparency {
                    draw_checkerboard(&bcr, ix, iy, iw, ih, 10.0);
                }
                bcr.translate(ix, iy);
                bcr.scale(vp.scale, vp.scale);
                let _ = bcr.set_source_surface(surf, 0.0, 0.0);
                if vp.scale * ds > 4.0 {
                    bcr.source().set_filter(cairo::Filter::Nearest);
                }
                let _ = bcr.paint();
                for (idx, ann) in s.session.doc.annotations.iter().enumerate() {
                    if active_edit_idx == Some(idx) || exclude_idx == Some(idx) {
                        continue;
                    }
                    let _ = paint_annotation(&bcr, ann, selected_non_text == Some(idx), Some(baked));
                }
                if let Some(border) = s.border {
                    paint_border(
                        &bcr,
                        s.session.doc.width() as f64,
                        s.session.doc.height() as f64,
                        border,
                    );
                }
                let _ = bcr.restore();
            }
            *cache = Some(ViewportCairoCache {
                key,
                surface: bg_surf.clone(),
            });
            bg_surf
        }
    };

    // Blit pre-rendered viewport background 1:1 (zero scaling!)
    let _ = cr.save();
    let _ = cr.set_source_surface(&cached_surface, 0.0, 0.0);
    let _ = cr.paint();
    let _ = cr.restore();

    // Paint only live per-frame deltas (dragged redaction patch, preview stroke, active text, OCR)
    let _ = cr.save();
    cr.rectangle(ix, iy, iw, ih);
    cr.clip();
    cr.translate(ix, iy);
    cr.scale(vp.scale, vp.scale);
    if let Some(idx) = exclude_idx {
        if let Some(ann) = s.session.doc.annotations.get(idx) {
            if let Some((patch, r)) = live_redaction_patch(baked, ann) {
                if let Ok(psurf) = rgba_to_cairo_surface(&patch) {
                    let _ = cr.set_source_surface(&psurf, r.x as f64, r.y as f64);
                    cr.rectangle(r.x as f64, r.y as f64, r.w as f64, r.h as f64);
                    let _ = cr.fill();
                }
            }
        }
    }
    if let Some(prev) = &s.session.preview {
        if let Some((patch, r)) = live_redaction_patch(baked, prev) {
            if let Ok(psurf) = rgba_to_cairo_surface(&patch) {
                let _ = cr.set_source_surface(&psurf, r.x as f64, r.y as f64);
                cr.rectangle(r.x as f64, r.y as f64, r.w as f64, r.h as f64);
                let _ = cr.fill();
            }
            cr.set_line_width(1.0 / vp.scale);
            cr.set_dash(&[4.0 / vp.scale, 3.0 / vp.scale], 0.0);
            cr.set_source_rgba(1.0, 1.0, 1.0, 0.85);
            cr.rectangle(r.x as f64, r.y as f64, r.w as f64, r.h as f64);
            let _ = cr.stroke();
            cr.set_dash(&[], 0.0);
        }
        let _ = paint_annotation(cr, prev, false, Some(baked));
    }
    if let Some(edit) = &s.active_text {
        draw_live_text_overlay(cr, edit, vp.scale);
    }
    if let Some(ocr) = &s.ocr {
        paint_ocr_overlay(cr, ocr, vp.scale);
    }
    let _ = cr.restore();

    let handles = s.session.visible_handles();
    paint_widget_overlays(cr, s, &vp, &handles, (ix, iy, iw, ih));
}

#[cfg(test)]
fn draw_checkerboard(cr: &cairo::Context, x: f64, y: f64, w: f64, h: f64, cell: f64) {
    cr.set_source_rgb(0.16, 0.17, 0.21);
    cr.rectangle(x, y, w, h);
    let _ = cr.fill();
    cr.set_source_rgb(0.22, 0.23, 0.28);
    let cols = (w / cell).ceil() as i32;
    let rows = (h / cell).ceil() as i32;
    for r in 0..rows {
        for c in 0..cols {
            if (r + c) % 2 == 0 {
                cr.rectangle(x + c as f64 * cell, y + r as f64 * cell, cell, cell);
            }
        }
    }
    let _ = cr.fill();
}

fn line_char_advance(cr: &cairo::Context, line: &str, char_count: usize) -> f64 {
    if char_count == 0 || line.is_empty() {
        return 0.0;
    }
    let prefix: String = line.chars().take(char_count).collect();
    cr.text_extents(&prefix)
        .map(|e| e.x_advance())
        .unwrap_or(0.0)
}

fn draw_live_text_overlay(cr: &cairo::Context, edit: &ActiveTextEdit, vp_scale: f64) {
    let _ = cr.save();
    cr.select_font_face("Sans", cairo::FontSlant::Normal, cairo::FontWeight::Bold);
    cr.set_font_size(edit.font_size);
    let line_h = edit.font_size * 1.32;
    let inv = 1.0 / vp_scale.max(0.25);

    // Paint text selection highlight per line before the glyphs so ink stays crisp on top.
    if let Some((sa, sb)) = edit.selection {
        if sa < sb {
            let mut offset = 0usize;
            for (i, line) in edit.text.split('\n').enumerate() {
                let len = line.chars().count();
                let line_start = offset;
                let line_end = offset + len;
                if sb > line_start && sa <= line_end {
                    let a = sa.saturating_sub(line_start).min(len);
                    let b = (sb.saturating_sub(line_start)).min(len);
                    let x0 = edit.pos.0 + line_char_advance(cr, line, a);
                    let mut x1 = edit.pos.0 + line_char_advance(cr, line, b);
                    if sb > line_end {
                        x1 = x1.max(x0 + edit.font_size * 0.35);
                    }
                    if x1 > x0 {
                        let y0 = edit.pos.1 + (i as f64) * line_h + edit.font_size * 0.06;
                        trace_rounded_rect(cr, x0, y0, x1 - x0, edit.font_size * 1.12, 3.0);
                        cr.set_source_rgba(0.24, 0.53, 0.98, 0.32);
                        let _ = cr.fill();
                    }
                }
                offset = line_end + 1;
            }
        }
    }

    paint_text(
        cr,
        edit.pos,
        &edit.text,
        edit.color,
        edit.font_size,
        edit.pill_bg,
    );

    if edit.caret_visible {
        let mut offset = 0usize;
        for (i, line) in edit.text.split('\n').enumerate() {
            let len = line.chars().count();
            let line_start = offset;
            let line_end = offset + len;
            if edit.cursor_char >= line_start && edit.cursor_char <= line_end {
                let cx = edit.pos.0 + line_char_advance(cr, line, edit.cursor_char - line_start);
                let top = edit.pos.1 + (i as f64) * line_h + edit.font_size * 0.08;
                let bot = top + edit.font_size * 1.05;
                let lum = 0.299 * edit.color.r + 0.587 * edit.color.g + 0.114 * edit.color.b;
                let halo = if lum < 0.22 {
                    (1.0, 1.0, 1.0, 0.5)
                } else {
                    (0.0, 0.0, 0.0, 0.45)
                };
                cr.set_line_cap(cairo::LineCap::Round);
                cr.set_line_width((3.4 * inv).max(2.0));
                cr.set_source_rgba(halo.0, halo.1, halo.2, halo.3);
                cr.move_to(cx, top);
                cr.line_to(cx, bot);
                let _ = cr.stroke();

                cr.set_line_width((1.8 * inv).max(1.2));
                cr.set_source_rgba(edit.color.r, edit.color.g, edit.color.b, 1.0);
                cr.move_to(cx, top);
                cr.line_to(cx, bot);
                let _ = cr.stroke();
                break;
            }
            offset = line_end + 1;
        }
    }
    let _ = cr.restore();
}

enum TextBeginAction {
    None,
    MoveCaret {
        pos_char: usize,
    },
    SelectRange(usize, usize),
    ExtendTo(usize),
}

fn wake_dormant_text(
    s: &mut CanvasState,
    idx: usize,
    img_pt: (f64, f64),
    vp: &ViewportTransform,
) -> Option<(String, usize, (f64, f64))> {
    let Some(Annotation::Text {
        pos,
        text,
        color,
        font_size,
        pill_bg,
    }) = s.session.doc.annotations.get(idx).cloned()
    else {
        return None;
    };
    let cursor_char = text_char_index_at(pos, &text, font_size, img_pt);
    s.session.doc.selected = Some(idx);
    s.session.pen_color = color;
    s.session.font_size = font_size;
    s.session.text_pill_bg = pill_bg;
    s.hovered_text_idx = None;
    s.text_drag = TextBoxDrag::Selecting {
        anchor_char: cursor_char,
    };
    let wpos = vp.image_to_widget(pos);
    s.active_text = Some(ActiveTextEdit {
        target: TextEditTarget::Edit(idx),
        pos,
        color,
        font_size,
        pill_bg,
        text: text.clone(),
        cursor_char,
        selection: None,
        caret_visible: true,
    });
    Some((text, cursor_char, wpos))
}

fn hit_dormant_text(annotations: &[Annotation], img_pt: (f64, f64), pad: f64) -> Option<usize> {
    annotations.iter().rposition(|a| {
        if let Annotation::Text { pos, text, font_size, .. } = a {
            let r = measure_text_box_detached(*pos, text, *font_size);
            img_pt.0 >= r.x - pad
                && img_pt.0 <= r.x + r.w + pad
                && img_pt.1 >= r.y - pad
                && img_pt.1 <= r.y + r.h + pad
        } else {
            false
        }
    })
}

fn hit_text_frame(frame: RectF, img_pt: (f64, f64), vp_scale: f64) -> TextBoxZone {
    let scale = vp_scale.max(0.25);
    let corner_tol = 11.0 / scale;
    let corners = [
        (frame.x, frame.y),
        (frame.x + frame.w, frame.y),
        (frame.x + frame.w, frame.y + frame.h),
        (frame.x, frame.y + frame.h),
    ];
    let mut best_corner: Option<(usize, f64)> = None;
    for (i, &(cx, cy)) in corners.iter().enumerate() {
        let d = (img_pt.0 - cx).hypot(img_pt.1 - cy);
        if d <= corner_tol && best_corner.is_none_or(|(_, bd)| d < bd) {
            best_corner = Some((i, d));
        }
    }
    if let Some((i, _)) = best_corner {
        return TextBoxZone::Corner(i);
    }

    // Centered top move grip pill sits at (frame.x + frame.w / 2, frame.y).
    let grip_x = frame.x + frame.w * 0.5;
    let grip_y = frame.y;
    if (img_pt.0 - grip_x).abs() <= 18.0 / scale && (img_pt.1 - grip_y).abs() <= 9.0 / scale {
        return TextBoxZone::Border;
    }

    let outer = 8.0 / scale;
    let in_outer = img_pt.0 >= frame.x - outer
        && img_pt.0 <= frame.x + frame.w + outer
        && img_pt.1 >= frame.y - outer
        && img_pt.1 <= frame.y + frame.h + outer;
    if !in_outer {
        return TextBoxZone::Outside;
    }

    let inset = (5.0 / scale).min(frame.w * 0.22).min(frame.h * 0.22);
    let in_inner = img_pt.0 >= frame.x + inset
        && img_pt.0 <= frame.x + frame.w - inset
        && img_pt.1 >= frame.y + inset
        && img_pt.1 <= frame.y + frame.h - inset;
    if in_inner {
        TextBoxZone::Inside
    } else {
        TextBoxZone::Border
    }
}

fn cursor_for_text_zone(zone: TextBoxZone, inside_cursor: &'static str) -> &'static str {
    match zone {
        TextBoxZone::Corner(0 | 2) => "nwse-resize",
        TextBoxZone::Corner(_) => "nesw-resize",
        TextBoxZone::Border => "grab",
        TextBoxZone::Inside | TextBoxZone::Outside => inside_cursor,
    }
}

fn resize_text_from_corner(
    corner: usize,
    start_frame: RectF,
    start_font_size: f64,
    text: &str,
    img_pt: (f64, f64),
    doc_w: f64,
    doc_h: f64,
) -> ((f64, f64), f64) {
    let anchor = match corner {
        0 => (start_frame.x + start_frame.w, start_frame.y + start_frame.h),
        1 => (start_frame.x, start_frame.y + start_frame.h),
        2 => (start_frame.x, start_frame.y),
        _ => (start_frame.x + start_frame.w, start_frame.y),
    };
    let sx = match corner {
        0 | 3 => (anchor.0 - img_pt.0) / start_frame.w.max(1.0),
        _ => (img_pt.0 - anchor.0) / start_frame.w.max(1.0),
    };
    let sy = match corner {
        0 | 1 => (anchor.1 - img_pt.1) / start_frame.h.max(1.0),
        _ => (img_pt.1 - anchor.1) / start_frame.h.max(1.0),
    };
    let ratio = sx.max(sy).clamp(0.25, 6.0);
    let new_font = (start_font_size * ratio).clamp(12.0, 96.0).round();
    let new_box = measure_text_box_detached((0.0, 0.0), text, new_font);
    let frame_x = match corner {
        0 | 3 => anchor.0 - new_box.w,
        _ => anchor.0,
    };
    let frame_y = match corner {
        0 | 1 => anchor.1 - new_box.h,
        _ => anchor.1,
    };
    let pos_x = clamp_safe(frame_x + TEXT_PAD_X, 0.0, (doc_w - 8.0).max(0.0));
    let pos_y = clamp_safe(frame_y + TEXT_PAD_Y, 0.0, (doc_h - 8.0).max(0.0));
    ((pos_x, pos_y), new_font)
}

fn draw_text_frame_widget(
    cr: &cairo::Context,
    vp: &ViewportTransform,
    frame: RectF,
    show_corners: bool,
    show_top_grip: bool,
) {
    let (wx0, wy0) = vp.image_to_widget((frame.x, frame.y));
    let (wx1, wy1) = vp.image_to_widget((frame.x + frame.w, frame.y + frame.h));
    let ww = (wx1 - wx0).max(16.0);
    let wh = (wy1 - wy0).max(16.0);

    let _ = cr.save();
    // Contrast halo so frame stays sharp on both bright white and dark captures
    trace_rounded_rect(cr, wx0, wy0, ww, wh, 5.0);
    cr.set_line_width(3.0);
    cr.set_source_rgba(0.0, 0.0, 0.0, 0.28);
    let _ = cr.stroke();

    trace_rounded_rect(cr, wx0, wy0, ww, wh, 5.0);
    cr.set_line_width(1.5);
    cr.set_source_rgba(0.23, 0.51, 0.96, 0.95);
    let _ = cr.stroke();

    if show_top_grip {
        let gw = 24.0;
        let gh = 6.0;
        let gx = wx0 + ww * 0.5 - gw * 0.5;
        let gy = wy0 - gh * 0.5;
        trace_rounded_rect(cr, gx, gy, gw, gh, 3.0);
        cr.set_source_rgba(1.0, 1.0, 1.0, 0.98);
        let _ = cr.fill_preserve();
        cr.set_line_width(1.6);
        cr.set_source_rgba(0.15, 0.39, 0.92, 1.0);
        let _ = cr.stroke();
    }

    if show_corners {
        for (hx, hy) in [(wx0, wy0), (wx0 + ww, wy0), (wx0 + ww, wy0 + wh), (wx0, wy0 + wh)] {
            cr.arc(hx, hy, 5.0, 0.0, std::f64::consts::TAU);
            cr.set_source_rgba(1.0, 1.0, 1.0, 1.0);
            let _ = cr.fill_preserve();
            cr.set_line_width(2.0);
            cr.set_source_rgba(0.15, 0.39, 0.92, 1.0);
            let _ = cr.stroke();
        }
    }
    let _ = cr.restore();
}

fn draw_text_hover_outline(cr: &cairo::Context, vp: &ViewportTransform, frame: RectF) {
    let (wx0, wy0) = vp.image_to_widget((frame.x, frame.y));
    let (wx1, wy1) = vp.image_to_widget((frame.x + frame.w, frame.y + frame.h));
    let ww = (wx1 - wx0).max(16.0);
    let wh = (wy1 - wy0).max(16.0);

    let _ = cr.save();
    cr.set_dash(&[4.0, 4.0], 0.0);
    trace_rounded_rect(cr, wx0, wy0, ww, wh, 5.0);
    cr.set_line_width(2.2);
    cr.set_source_rgba(0.0, 0.0, 0.0, 0.22);
    let _ = cr.stroke();

    trace_rounded_rect(cr, wx0, wy0, ww, wh, 5.0);
    cr.set_line_width(1.2);
    cr.set_source_rgba(0.23, 0.51, 0.96, 0.60);
    let _ = cr.stroke();
    cr.set_dash(&[], 0.0);
    let _ = cr.restore();
}

#[cfg(test)]
mod perf_tests {
    use super::*;
    use std::time::Instant;

    #[test]
    fn frame_time_budget_4k_50_strokes() {
        let img = RgbaBuffer::from_rgba(3840, 2160, vec![220u8; 3840 * 2160 * 4])
            .expect("4K test buffer");
        let mut doc = SnipDocument::new(img);
        for i in 0..50 {
            let y = 80.0 + (i as f64) * 36.0;
            doc.push_annotation(Annotation::Pen {
                points: vec![(80.0, y), (600.0, y + 12.0), (1400.0, y - 6.0)],
                color: Color::rgb(0.9, 0.2, 0.2),
                width: 4.0,
            });
        }
        doc.push_annotation(Annotation::Blur {
            rect: RectF {
                x: 400.0,
                y: 400.0,
                w: 180.0,
                h: 90.0,
            },
            radius: 14,
        });
        let mut state = CanvasState::new(doc);
        state.device_scale = 1.25;
        let logical_w = 2400.0; // 3000 device px at 125 % scaling
        let logical_h = 1352.0; // 1690 device px at 125 % scaling

        let target = cairo::ImageSurface::create(cairo::Format::ARgb32, 3000, 1690).unwrap();
        target.set_device_scale(1.25, 1.25);
        let cr = cairo::Context::new(&target).unwrap();

        // Warm caches on frame 0 (first frame builds viewport background + baked texture)
        state.session.pointer_down((100.0, 100.0), false, 8.0, 8.0, 1);
        draw_canvas(&cr, &state, logical_w, logical_h);

        let mut samples_ms = Vec::with_capacity(20);
        for f in 0..20 {
            let x = 120.0 + (f as f64) * 18.0;
            state.session.pointer_move((x, 140.0 + (f as f64) * 4.0), false, 8.0);
            let t0 = Instant::now();
            draw_canvas(&cr, &state, logical_w, logical_h);
            target.flush();
            samples_ms.push(t0.elapsed().as_secs_f64() * 1000.0);
        }
        state.session.pointer_up();
        samples_ms.sort_by(|a, b| a.total_cmp(b));
        let median_ms = samples_ms[samples_ms.len() / 2];
        let max_ms = *samples_ms.last().unwrap();
        eprintln!(
            "4K 3000x1690 (50 strokes + live preview) frame time: median={median_ms:.2} ms, max={max_ms:.2} ms"
        );
        #[cfg(not(debug_assertions))]
        assert!(
            median_ms <= 8.0,
            "4K frame median {median_ms:.2} ms exceeded 8.0 ms guardrail"
        );

        // Also benchmark moving an existing Blur box on 4K (partial redaction only)
        state.session.set_tool(ToolKind::Select);
        state.session.pointer_down((480.0, 440.0), false, 11.0, 8.0, 1);
        assert_eq!(state.session.active_redaction_drag_index(), Some(50));
        // Frame 0 of blur drag caches the background excluding blur #50
        state.session.pointer_move((492.0, 446.0), false, 8.0);
        draw_canvas(&cr, &state, logical_w, logical_h);

        let mut blur_ms = Vec::with_capacity(10);
        for f in 0..10 {
            state
                .session
                .pointer_move((500.0 + (f as f64) * 8.0, 450.0 + (f as f64) * 4.0), false, 8.0);
            let t0 = Instant::now();
            draw_canvas(&cr, &state, logical_w, logical_h);
            target.flush();
            blur_ms.push(t0.elapsed().as_secs_f64() * 1000.0);
        }
        state.session.pointer_up();
        blur_ms.sort_by(|a, b| a.total_cmp(b));
        let blur_median_ms = blur_ms[blur_ms.len() / 2];
        let blur_max_ms = *blur_ms.last().unwrap();
        eprintln!(
            "4K 3000x1690 (blur drag) frame time: median={blur_median_ms:.2} ms, max={blur_max_ms:.2} ms"
        );
        #[cfg(not(debug_assertions))]
        assert!(
            blur_median_ms <= 8.0,
            "4K blur drag median {blur_median_ms:.2} ms exceeded 8.0 ms guardrail"
        );
    }

    #[test]
    fn large_window_keeps_native_100_percent_dpi_without_blurry_upscaling() {
        let img = RgbaBuffer::new_empty(600, 400);
        let mut state = CanvasState::new(SnipDocument::new(img));
        state.device_scale = 1.25;

        // Window larger than image (e.g., 1600x900 logical = 2000x1125 physical): stays at 100 % DPI.
        let vp = state.viewport(1600.0, 900.0);
        assert_eq!(state.zoom_percent(1600.0, 900.0), 100);
        assert!((vp.scale * state.device_scale - 1.0).abs() < 1e-6);

        // Offset is snapped to the 1.25 physical pixel grid.
        assert!(((vp.offset_x * 1.25) - (vp.offset_x * 1.25).round()).abs() < 1e-9);
        assert!(((vp.offset_y * 1.25) - (vp.offset_y * 1.25).round()).abs() < 1e-9);
    }

    #[test]
    fn surface_pixel_snap_aligns_nonzero_fractional_origin() {
        for &(ds, ox, oy) in &[(1.25, 0.0, 41.0), (1.5, 11.5, 43.25), (1.25, 13.3, 57.7)] {
            let (six, siy, _siw, _sih, dw, dh) =
                snap_rect_to_surface_pixels(23.2, 19.6, 600.0 / ds, 400.0 / ds, ds, (ox, oy));
            let px = (ox + six) * ds;
            let py = (oy + siy) * ds;
            assert!((px - px.round()).abs() < 1e-9, "unaligned surface x: {px}");
            assert!((py - py.round()).abs() < 1e-9, "unaligned surface y: {py}");
            assert_eq!((dw, dh), (600, 400));
        }
    }

    #[test]
    fn zoom_around_focal_point_keeps_image_spot_under_pointer_and_clamps_pan() {
        let img = RgbaBuffer::new_empty(1600, 900);
        let mut state = CanvasState::new(SnipDocument::new(img));
        state.device_scale = 1.25;
        let (w, h) = (1000.0, 600.0);
        let focal = (320.0, 210.0);
        let before_img = state.viewport(w, h).widget_to_image(focal);

        state.set_zoom_around(2.5, focal, w, h);
        let after_widget = state.viewport(w, h).image_to_widget(before_img);
        assert!(
            (after_widget.0 - focal.0).abs() < 2.0 && (after_widget.1 - focal.1).abs() < 2.0,
            "focal drifted: before={focal:?} after={after_widget:?}"
        );

        // Zooming back out to <= 1.0 centers and clamps pan to zero.
        state.set_zoom_around(1.0, focal, w, h);
        assert_eq!(state.pan, (0.0, 0.0));
    }

    #[test]
    fn rubber_band_zoom_is_smooth_bounded_and_exact_inside_limits() {
        let (min_z, max_z) = (0.55, 12.0);
        assert_eq!(rubber_band_zoom(1.0, min_z, max_z), 1.0);
        assert_eq!(rubber_band_zoom(0.55, min_z, max_z), 0.55);
        assert_eq!(rubber_band_zoom(12.0, min_z, max_z), 12.0);

        // Below min: resists smoothly, stays monotonically decreasing, never collapses to <= 0.1.
        let r1 = rubber_band_zoom(0.45, min_z, max_z);
        let r2 = rubber_band_zoom(0.10, min_z, max_z);
        let r3 = rubber_band_zoom(0.01, min_z, max_z);
        assert!(r1 < min_z && r2 < r1 && r3 < r2);
        assert!(r3 > 0.35, "extreme zoom-out collapsed too small: {r3}");

        // Above max: resists smoothly, never exceeds geometry.rs MAX 16.0.
        let hi = rubber_band_zoom(80.0, min_z, max_z);
        assert!(hi > max_z && hi < 16.0, "upper rubber-band overflowed: {hi}");
    }

    #[test]
    fn min_rest_zoom_prevents_tiny_postage_stamp_and_scales_for_small_snips() {
        let big = CanvasState::new(SnipDocument::new(RgbaBuffer::new_empty(1920, 1080)));
        assert!((big.min_rest_zoom(1000.0, 600.0) - MIN_REST_ZOOM).abs() < 1e-6);

        // Tiny 260x180 snip at 1.0 scale: cannot shrink below ~240 px (~0.92).
        let small = CanvasState::new(SnipDocument::new(RgbaBuffer::new_empty(260, 180)));
        let small_min = small.min_rest_zoom(1000.0, 600.0);
        assert!(small_min > 0.90 && small_min <= 1.0, "got {small_min}");

        // Very tiny 120x80 snip: already < 240 px so resting min zoom stops at 1.0.
        let tiny = CanvasState::new(SnipDocument::new(RgbaBuffer::new_empty(120, 80)));
        assert!((tiny.min_rest_zoom(1000.0, 600.0) - 1.0).abs() < 1e-6);
    }

    #[test]
    fn pan_limits_allow_two_finger_panning_both_zoomed_in_and_zoomed_out() {
        let mut state = CanvasState::new(SnipDocument::new(RgbaBuffer::new_empty(1600, 900)));
        let (w, h) = (1000.0, 600.0);

        // Zoomed out (< 1.0): draw area is smaller than window -> user can glide the photo
        // cleanly inside the window margin, clamped so it never leaves the viewport.
        state.zoom = 0.6;
        let (mx, my) = state.pan_limits(w, h);
        assert!(mx > 150.0 && my > 100.0, "pan limits too tight when zoomed out: ({mx}, {my})");
        state.pan = (9999.0, -9999.0);
        state.clamp_pan(w, h);
        assert_eq!(state.pan, (mx, -my));

        // Zoomed in (> 1.0): standard pan inside enlarged image.
        state.zoom = 2.0;
        let (zx, zy) = state.pan_limits(w, h);
        assert!(zx > 400.0 && zy > 200.0);
    }

    #[test]
    fn pinch_snapback_target_snaps_overshoot_and_100_percent_detent() {
        let mut state = CanvasState::new(SnipDocument::new(RgbaBuffer::new_empty(1600, 900)));
        let (w, h) = (1000.0, 600.0);

        // Undershooting min_rest_zoom snaps back cleanly to min_rest_zoom (never 0.2).
        state.zoom = 0.42;
        state.pan = (80.0, 40.0);
        let (tz, tp) = state.compute_pinch_snapback(w, h);
        assert!((tz - MIN_REST_ZOOM).abs() < 1e-6, "got {tz}");
        assert!(tp.0.abs() <= state.pan_limits(w, h).0 + 1e-6);

        // Overshooting MAX_REST_ZOOM snaps back to MAX_REST_ZOOM.
        state.zoom = 14.5;
        let (tz_hi, _) = state.compute_pinch_snapback(w, h);
        assert!((tz_hi - MAX_REST_ZOOM).abs() < 1e-6);

        // Releasing within the 100 % detent snaps crisply to exact 1.0 & centered.
        state.zoom = 1.03;
        state.pan = (18.0, -12.0);
        let (tz_det, tp_det) = state.compute_pinch_snapback(w, h);
        assert_eq!(tz_det, 1.0);
        assert_eq!(tp_det, (0.0, 0.0));
    }
}
