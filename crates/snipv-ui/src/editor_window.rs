use crate::canvas::{CanvasCallbacks, EditorCanvas};
use crate::render::{
    export_document_png_bytes, generate_sample_desktop_rgba, save_document_to_file,
};
use crate::shell::{GlassTracker, ShellBridge};
use crate::theme::{
    EDITOR_H, EDITOR_W, apply_theme_classes, dynamic_css, resolve_is_dark,
};
use chrono::Local;
use gtk::prelude::*;
use gtk::{gdk, gio, glib};
use snipv_core::{
    Annotation, Color, HIGHLIGHTER_PALETTE, PEN_PALETTE, RectF, RectI, RgbaBuffer, SnipDocument,
    SnipSettings, ThemeMode, ToolKind,
};
use std::cell::{Cell, RefCell};
use std::rc::Rc;

pub struct EditorWindow {
    pub win: gtk::Window,
    pub frame: gtk::Box,
    pub canvas: Rc<EditorCanvas>,
    shell: ShellBridge,
    settings: Rc<RefCell<SnipSettings>>,
    dyn_css: gtk::CssProvider,
    crop_bar: gtk::Box,
    crop_size_lbl: gtk::Label,
    dim_lbl: gtk::Label,
    zoom_lbl: gtk::Label,
    undo_btn: gtk::Button,
    redo_btn: gtk::Button,
    toast_lbl: gtk::Label,
    toast_rev: gtk::Revealer,
    toast_gen: Rc<Cell<u64>>,
    copy_debounce: Rc<RefCell<Option<glib::SourceId>>>,
    tool_buttons: Rc<RefCell<Vec<(ToolKind, gtk::Button)>>>,
    shapes_btn: gtk::MenuButton,
    blur_btn: gtk::MenuButton,
    glass: Option<Rc<GlassTracker>>,
}

impl EditorWindow {
    pub fn new(
        app: Option<&gtk::Application>,
        shell: ShellBridge,
        settings: Rc<RefCell<SnipSettings>>,
        dyn_css: gtk::CssProvider,
        initial_doc: SnipDocument,
        on_new_snip: Rc<dyn Fn()>,
    ) -> Rc<Self> {
        let win = gtk::Window::builder()
            .title("SnipV")
            .default_width(EDITOR_W)
            .default_height(EDITOR_H)
            .decorated(true)
            .hide_on_close(true)
            .build();
        if let Some(a) = app {
            win.set_application(Some(a));
        }
        win.add_css_class("snipv-window");

        let is_dark = resolve_is_dark(settings.borrow().theme);
        apply_theme_classes(&win, is_dark);

        let frame = gtk::Box::new(gtk::Orientation::Vertical, 0);
        frame.add_css_class("snipv-frame");

        // Shared mutable handles needed during wiring
        let crop_bar = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        crop_bar.add_css_class("crop-confirm-bar");
        crop_bar.set_halign(gtk::Align::Center);
        crop_bar.set_valign(gtk::Align::End);
        crop_bar.set_margin_bottom(14);
        crop_bar.set_visible(false);

        let crop_size_lbl = gtk::Label::new(Some("0 × 0 px"));
        crop_size_lbl.add_css_class("status-label");
        let crop_apply_btn = gtk::Button::with_label("✓ Apply Crop");
        crop_apply_btn.add_css_class("primary-pill");
        let crop_cancel_btn = gtk::Button::with_label("✕ Cancel");
        crop_cancel_btn.add_css_class("secondary-pill");
        crop_bar.append(&crop_size_lbl);
        crop_bar.append(&crop_apply_btn);
        crop_bar.append(&crop_cancel_btn);

        let dim_lbl = gtk::Label::new(Some(""));
        dim_lbl.add_css_class("status-label");
        let zoom_lbl = gtk::Label::new(Some("Fit · 100%"));
        zoom_lbl.add_css_class("status-label");

        let toast_rev = gtk::Revealer::builder()
            .transition_type(gtk::RevealerTransitionType::Crossfade)
            .transition_duration(140)
            .reveal_child(false)
            .halign(gtk::Align::Center)
            .valign(gtk::Align::Start)
            .margin_top(12)
            .build();
        let toast_lbl = gtk::Label::new(None);
        toast_lbl.add_css_class("toast-pill");
        toast_rev.set_child(Some(&toast_lbl));

        let undo_btn = gtk::Button::with_label("↶");
        undo_btn.add_css_class("action-btn");
        undo_btn.set_tooltip_text(Some("Undo (Ctrl+Z)"));
        let redo_btn = gtk::Button::with_label("↷");
        redo_btn.add_css_class("action-btn");
        redo_btn.set_tooltip_text(Some("Redo (Ctrl+Y)"));

        let tool_buttons: Rc<RefCell<Vec<(ToolKind, gtk::Button)>>> = Rc::default();
        let shapes_btn = gtk::MenuButton::new();
        shapes_btn.set_label("⬈ Shapes");
        shapes_btn.add_css_class("tool-btn");
        shapes_btn.set_tooltip_text(Some("Arrow, Line, Rectangle, Circle, Step 1·2·3"));

        let blur_btn = gtk::MenuButton::new();
        blur_btn.set_label("▦ Blur");
        blur_btn.add_css_class("tool-btn");
        blur_btn.set_tooltip_text(Some("Blur or Pixelate sensitive areas"));

        let toast_gen = Rc::new(Cell::new(0u64));
        let copy_debounce: Rc<RefCell<Option<glib::SourceId>>> = Rc::default();

        // Placeholder canvas callbacks wired after Self creation via late-bound weak ref
        let editor_weak: Rc<RefCell<Option<std::rc::Weak<EditorWindow>>>> = Rc::default();
        let ew_state = Rc::clone(&editor_weak);
        let ew_color = Rc::clone(&editor_weak);
        let ew_crop = Rc::clone(&editor_weak);

        let canvas = EditorCanvas::new(
            initial_doc,
            CanvasCallbacks {
                on_state_changed: Rc::new(move |modified| {
                    if let Some(ed) = ew_state.borrow().as_ref().and_then(|w| w.upgrade()) {
                        ed.sync_status();
                        if modified {
                            ed.schedule_auto_copy();
                        }
                    }
                }),
                on_color_picked: Rc::new(move |hex| {
                    if let Some(ed) = ew_color.borrow().as_ref().and_then(|w| w.upgrade()) {
                        ed.shell.copy_text(&hex);
                        ed.show_toast(&format!("Copied {hex}"));
                    }
                }),
                on_crop_changed: Rc::new(move |rect| {
                    if let Some(ed) = ew_crop.borrow().as_ref().and_then(|w| w.upgrade()) {
                        if let Some(r) = rect {
                            ed.crop_size_lbl.set_text(&format!("{} × {} px", r.w, r.h));
                        }
                    }
                }),
            },
        );
        {
            let s = settings.borrow();
            let mut cs = canvas.state.borrow_mut();
            cs.pen_color = s.pen_color();
            cs.pen_width = s.pen_width;
            cs.highlighter_color = s.highlighter_color();
            cs.highlighter_width = s.highlighter_width;
            cs.blur_radius = s.blur_radius;
            cs.pixelate_block_size = s.pixelate_block_size;
        }
        canvas.overlay.add_overlay(&crop_bar);
        canvas.overlay.add_overlay(&toast_rev);

        // Top toolbar
        let toolbar = build_toolbar(
            &canvas,
            &settings,
            &tool_buttons,
            &shapes_btn,
            &blur_btn,
            &undo_btn,
            &redo_btn,
            on_new_snip,
            &editor_weak,
        );

        // Bottom status strip
        let statusbar = gtk::Box::new(gtk::Orientation::Horizontal, 12);
        statusbar.add_css_class("snipv-statusbar");
        let hint_lbl = gtk::Label::new(Some(
            "Ctrl+C Copy · Ctrl+S Save · Ctrl+Z Undo · Shift+Drag Straight/Square · Ctrl+Scroll Zoom",
        ));
        hint_lbl.add_css_class("status-label");
        hint_lbl.set_hexpand(true);
        hint_lbl.set_halign(gtk::Align::End);
        statusbar.append(&dim_lbl);
        statusbar.append(&zoom_lbl);
        statusbar.append(&hint_lbl);

        frame.append(&toolbar);
        frame.append(&canvas.overlay);
        frame.append(&statusbar);
        win.set_child(Some(&frame));

        let glass = Some(GlassTracker::new(shell.clone(), &win, &frame, 16.0));

        let ed = Rc::new(Self {
            win: win.clone(),
            frame,
            canvas: Rc::clone(&canvas),
            shell,
            settings,
            dyn_css,
            crop_bar: crop_bar.clone(),
            crop_size_lbl,
            dim_lbl,
            zoom_lbl,
            undo_btn: undo_btn.clone(),
            redo_btn: redo_btn.clone(),
            toast_lbl,
            toast_rev,
            toast_gen,
            copy_debounce,
            tool_buttons,
            shapes_btn,
            blur_btn,
            glass,
        });
        *editor_weak.borrow_mut() = Some(Rc::downgrade(&ed));

        // Wire Crop Apply / Cancel
        {
            let ed_ref = Rc::clone(&ed);
            crop_apply_btn.connect_clicked(move |_| ed_ref.apply_crop());
        }
        {
            let ed_ref = Rc::clone(&ed);
            crop_cancel_btn.connect_clicked(move |_| ed_ref.cancel_crop());
        }

        // Wire Undo / Redo
        {
            let ed_ref = Rc::clone(&ed);
            undo_btn.connect_clicked(move |_| ed_ref.undo());
        }
        {
            let ed_ref = Rc::clone(&ed);
            redo_btn.connect_clicked(move |_| ed_ref.redo());
        }

        // Window keyboard shortcuts
        let keys = gtk::EventControllerKey::new();
        {
            let ed_ref = Rc::clone(&ed);
            keys.connect_key_pressed(move |_, key, _, mods| {
                let ctrl = mods.contains(gdk::ModifierType::CONTROL_MASK);
                let shift = mods.contains(gdk::ModifierType::SHIFT_MASK);
                if ctrl && (key == gdk::Key::c || key == gdk::Key::C) {
                    ed_ref.copy_to_clipboard();
                    return glib::Propagation::Stop;
                }
                if ctrl && (key == gdk::Key::s || key == gdk::Key::S) {
                    ed_ref.prompt_save_dialog();
                    return glib::Propagation::Stop;
                }
                if ctrl && (key == gdk::Key::z || key == gdk::Key::Z) {
                    if shift {
                        ed_ref.redo();
                    } else {
                        ed_ref.undo();
                    }
                    return glib::Propagation::Stop;
                }
                if ctrl && (key == gdk::Key::y || key == gdk::Key::Y) {
                    ed_ref.redo();
                    return glib::Propagation::Stop;
                }
                if ctrl && key == gdk::Key::_0 {
                    let mut s = ed_ref.canvas.state.borrow_mut();
                    s.zoom = 1.0;
                    s.pan = (0.0, 0.0);
                    drop(s);
                    ed_ref.canvas.queue_draw();
                    ed_ref.sync_status();
                    return glib::Propagation::Stop;
                }
                if key == gdk::Key::Delete {
                    let deleted = ed_ref.canvas.state.borrow_mut().doc.delete_selected();
                    if deleted {
                        ed_ref.canvas.queue_draw();
                        ed_ref.sync_status();
                        ed_ref.schedule_auto_copy();
                    }
                    return glib::Propagation::Stop;
                }
                if ed_ref.canvas.state.borrow().tool == ToolKind::Crop {
                    if key == gdk::Key::Return || key == gdk::Key::KP_Enter {
                        ed_ref.apply_crop();
                        return glib::Propagation::Stop;
                    }
                    if key == gdk::Key::Escape {
                        ed_ref.cancel_crop();
                        return glib::Propagation::Stop;
                    }
                }
                glib::Propagation::Proceed
            });
        }
        win.add_controller(keys);

        {
            let ed_ref = Rc::clone(&ed);
            win.connect_close_request(move |_| {
                if let Some(g) = &ed_ref.glass {
                    g.stop();
                }
                glib::Propagation::Proceed
            });
        }

        ed.select_tool(ToolKind::Pen);
        ed.sync_status();
        ed
    }

    pub fn load_capture(&self, buf: RgbaBuffer) {
        {
            let mut s = self.canvas.state.borrow_mut();
            s.doc = SnipDocument::new(buf);
            s.zoom = 1.0;
            s.pan = (0.0, 0.0);
            s.crop_rect = None;
            if s.tool == ToolKind::Crop {
                s.tool = ToolKind::Pen;
            }
        }
        self.crop_bar.set_visible(false);
        self.select_tool(ToolKind::Pen);
        self.canvas.queue_draw();
        self.sync_status();
        self.present();
        if self.settings.borrow().auto_copy_on_capture {
            self.copy_to_clipboard();
        }
    }

    pub fn present(&self) {
        let is_dark = resolve_is_dark(self.settings.borrow().theme);
        apply_theme_classes(&self.win, is_dark);
        self.dyn_css
            .load_from_string(&dynamic_css(&self.settings.borrow(), is_dark));
        self.win.present();
        if let Some(g) = &self.glass {
            g.start();
        }
    }

    pub fn select_tool(&self, tool: ToolKind) {
        self.canvas.set_tool(tool);
        if tool == ToolKind::Crop {
            if let Some(r) = self.canvas.state.borrow().crop_rect {
                self.crop_size_lbl.set_text(&format!("{} × {} px", r.w, r.h));
            }
            self.crop_bar.set_visible(true);
        } else {
            self.crop_bar.set_visible(false);
        }
        for (tk, btn) in self.tool_buttons.borrow().iter() {
            if *tk == tool {
                btn.add_css_class("active");
            } else {
                btn.remove_css_class("active");
            }
        }
        if matches!(
            tool,
            ToolKind::Arrow
                | ToolKind::Line
                | ToolKind::Rectangle
                | ToolKind::Ellipse
                | ToolKind::StepNumber
        ) {
            self.shapes_btn.add_css_class("active");
        } else {
            self.shapes_btn.remove_css_class("active");
        }
        if matches!(tool, ToolKind::Blur | ToolKind::Pixelate) {
            self.blur_btn.add_css_class("active");
        } else {
            self.blur_btn.remove_css_class("active");
        }
    }

    pub fn set_crop_rect(&self, rect: RectI) {
        self.canvas.state.borrow_mut().crop_rect = Some(rect);
        self.crop_size_lbl
            .set_text(&format!("{} × {} px", rect.w, rect.h));
        self.canvas.queue_draw();
    }

    pub fn apply_crop(&self) {
        let applied = self.canvas.state.borrow_mut().apply_active_crop();
        self.crop_bar.set_visible(false);
        self.select_tool(ToolKind::Pen);
        self.canvas.queue_draw();
        self.sync_status();
        if applied {
            self.show_toast("Cropped image");
            if self.settings.borrow().auto_copy_on_edit {
                self.copy_to_clipboard();
            }
        }
    }

    pub fn cancel_crop(&self) {
        self.canvas.state.borrow_mut().cancel_crop_mode();
        self.crop_bar.set_visible(false);
        self.select_tool(ToolKind::Pen);
        self.canvas.queue_draw();
    }

    pub fn undo(&self) {
        let changed = self.canvas.state.borrow_mut().doc.undo();
        if changed {
            self.canvas.queue_draw();
            self.sync_status();
            self.schedule_auto_copy();
        }
    }

    pub fn redo(&self) {
        let changed = self.canvas.state.borrow_mut().doc.redo();
        if changed {
            self.canvas.queue_draw();
            self.sync_status();
            self.schedule_auto_copy();
        }
    }

    pub fn copy_to_clipboard(&self) {
        let bytes = {
            let s = self.canvas.state.borrow();
            export_document_png_bytes(&s.doc)
        };
        match bytes {
            Ok(png) => {
                if self.shell.copy_png_bytes(&png) {
                    self.show_toast("Copied to clipboard");
                } else {
                    self.show_toast("Clipboard copy failed");
                }
            }
            Err(e) => self.show_toast(&format!("Export error: {e}")),
        }
    }

    pub fn schedule_auto_copy(&self) {
        if !self.settings.borrow().auto_copy_on_edit {
            return;
        }
        if let Some(id) = self.copy_debounce.borrow_mut().take() {
            id.remove();
        }
        let canvas = Rc::clone(&self.canvas);
        let shell = self.shell.clone();
        let slot = Rc::clone(&self.copy_debounce);
        let id = glib::timeout_add_local_once(std::time::Duration::from_millis(260), move || {
            *slot.borrow_mut() = None;
            let bytes = {
                let s = canvas.state.borrow();
                export_document_png_bytes(&s.doc)
            };
            if let Ok(png) = bytes {
                shell.copy_png_bytes(&png);
            }
        });
        *self.copy_debounce.borrow_mut() = Some(id);
    }

    pub fn prompt_save_dialog(&self) {
        let stamp = Local::now().format("Screenshot_%Y-%m-%d_%H-%M-%S.png").to_string();
        let save_dir = self.settings.borrow().save_dir.clone();
        let _ = std::fs::create_dir_all(&save_dir);

        let filter_png = gtk::FileFilter::new();
        filter_png.set_name(Some("PNG / JPEG Images"));
        filter_png.add_mime_type("image/png");
        filter_png.add_mime_type("image/jpeg");
        let filters = gio::ListStore::new::<gtk::FileFilter>();
        filters.append(&filter_png);

        let dialog = gtk::FileDialog::builder()
            .title("Save Screenshot")
            .initial_folder(&gio::File::for_path(&save_dir))
            .initial_name(&stamp)
            .filters(&filters)
            .build();

        let canvas = Rc::clone(&self.canvas);
        let toast_lbl = self.toast_lbl.clone();
        let toast_rev = self.toast_rev.clone();
        let toast_gen = Rc::clone(&self.toast_gen);
        dialog.save(Some(&self.win), gio::Cancellable::NONE, move |res| {
            if let Ok(file) = res {
                if let Some(path) = file.path() {
                    let doc = canvas.state.borrow().doc.clone();
                    match save_document_to_file(&doc, &path) {
                        Ok(()) => show_toast_parts(
                            &toast_lbl,
                            &toast_rev,
                            &toast_gen,
                            &format!(
                                "Saved {}",
                                path.file_name()
                                    .and_then(|s| s.to_str())
                                    .unwrap_or("image")
                            ),
                        ),
                        Err(e) => show_toast_parts(&toast_lbl, &toast_rev, &toast_gen, &e),
                    }
                }
            }
        });
    }

    pub fn sync_status(&self) {
        let s = self.canvas.state.borrow();
        self.dim_lbl
            .set_text(&format!("{} × {} px", s.doc.width(), s.doc.height()));
        let pct = (s.zoom * 100.0).round() as i32;
        self.zoom_lbl.set_text(&format!("Zoom {pct}%"));
        self.undo_btn.set_sensitive(s.doc.can_undo());
        self.redo_btn.set_sensitive(s.doc.can_redo());
    }

    pub fn show_toast(&self, msg: &str) {
        show_toast_parts(&self.toast_lbl, &self.toast_rev, &self.toast_gen, msg);
    }

    pub fn refresh_theme(&self) {
        let is_dark = resolve_is_dark(self.settings.borrow().theme);
        apply_theme_classes(&self.win, is_dark);
        self.dyn_css
            .load_from_string(&dynamic_css(&self.settings.borrow(), is_dark));
        self.canvas.queue_draw();
    }
}

fn show_toast_parts(
    lbl: &gtk::Label,
    rev: &gtk::Revealer,
    generation: &Rc<Cell<u64>>,
    msg: &str,
) {
    let next = generation.get().wrapping_add(1);
    generation.set(next);
    lbl.set_text(msg);
    rev.set_reveal_child(true);
    let rev_c = rev.clone();
    let gen_c = Rc::clone(generation);
    glib::timeout_add_local_once(std::time::Duration::from_millis(1900), move || {
        if gen_c.get() == next {
            rev_c.set_reveal_child(false);
        }
    });
}

#[allow(clippy::too_many_arguments)]
fn build_toolbar(
    canvas: &Rc<EditorCanvas>,
    settings: &Rc<RefCell<SnipSettings>>,
    tool_buttons: &Rc<RefCell<Vec<(ToolKind, gtk::Button)>>>,
    shapes_btn: &gtk::MenuButton,
    blur_btn: &gtk::MenuButton,
    undo_btn: &gtk::Button,
    redo_btn: &gtk::Button,
    on_new_snip: Rc<dyn Fn()>,
    editor_weak: &Rc<RefCell<Option<std::rc::Weak<EditorWindow>>>>,
) -> gtk::Box {
    let bar = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    bar.add_css_class("snipv-toolbar");

    // Left: + New button
    let new_btn = gtk::Button::with_label("+ New");
    new_btn.add_css_class("new-snip-btn");
    new_btn.set_tooltip_text(Some("Take a new snip (Win+Shift+S)"));
    new_btn.connect_clicked(move |_| on_new_snip());
    bar.append(&new_btn);

    let spacer_l = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    spacer_l.set_hexpand(true);
    bar.append(&spacer_l);

    // Center: Windows 11 Snipping Tool strip
    let strip = gtk::Box::new(gtk::Orientation::Horizontal, 3);
    strip.add_css_class("snipv-tool-group");

    let add_tool = |tk: ToolKind, label: &str, tip: &str| -> gtk::Button {
        let b = gtk::Button::with_label(label);
        b.add_css_class("tool-btn");
        b.set_tooltip_text(Some(tip));
        let ew = Rc::clone(editor_weak);
        b.connect_clicked(move |_| {
            if let Some(ed) = ew.borrow().as_ref().and_then(|w| w.upgrade()) {
                ed.select_tool(tk);
            }
        });
        strip.append(&b);
        tool_buttons.borrow_mut().push((tk, b.clone()));
        b
    };

    add_tool(ToolKind::Select, "↖", "Select & move annotations");

    // Pen + color/thickness popover
    let pen_btn = add_tool(ToolKind::Pen, "✒ Pen", "Ballpoint pen");
    let pen_opt = build_pen_options_btn(canvas, settings, editor_weak);
    strip.append(&pen_opt);

    // Highlighter + color/thickness popover
    let _hl_btn = add_tool(ToolKind::Highlighter, "🖍 Highlight", "Highlighter (keeps text sharp)");
    let hl_opt = build_highlighter_options_btn(canvas, settings, editor_weak);
    strip.append(&hl_opt);
    let _ = pen_btn;

    // Shapes popover menu
    shapes_btn.set_popover(Some(&build_shapes_popover(shapes_btn, editor_weak)));
    strip.append(shapes_btn);

    add_tool(ToolKind::Text, "T", "Insert text label");

    // Blur / Pixelate popover menu
    blur_btn.set_popover(Some(&build_blur_popover(blur_btn, editor_weak)));
    strip.append(blur_btn);

    // Eraser + Erase All Ink popover
    add_tool(ToolKind::Eraser, "⌫", "Stroke eraser (click or drag across ink)");
    strip.append(&build_eraser_options_btn(canvas, editor_weak));

    add_tool(ToolKind::Crop, "◰ Crop", "Crop photo (Enter applies, Esc cancels)");
    add_tool(ToolKind::ColorPicker, "💧", "Color picker (click to copy #HEX)");

    let sep = gtk::Box::new(gtk::Orientation::Vertical, 0);
    sep.add_css_class("snipv-sep");
    strip.append(&sep);
    strip.append(undo_btn);
    strip.append(redo_btn);

    bar.append(&strip);

    let spacer_r = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    spacer_r.set_hexpand(true);
    bar.append(&spacer_r);

    // Right: Copy, Save, Settings
    let copy_btn = gtk::Button::with_label("⎘ Copy");
    copy_btn.add_css_class("primary-pill");
    copy_btn.set_tooltip_text(Some("Copy image to clipboard / ClipV (Ctrl+C)"));
    {
        let ew = Rc::clone(editor_weak);
        copy_btn.connect_clicked(move |_| {
            if let Some(ed) = ew.borrow().as_ref().and_then(|w| w.upgrade()) {
                ed.copy_to_clipboard();
            }
        });
    }
    bar.append(&copy_btn);

    let save_btn = gtk::Button::with_label("💾 Save");
    save_btn.add_css_class("secondary-pill");
    save_btn.set_tooltip_text(Some("Save PNG or JPEG (Ctrl+S)"));
    {
        let ew = Rc::clone(editor_weak);
        save_btn.connect_clicked(move |_| {
            if let Some(ed) = ew.borrow().as_ref().and_then(|w| w.upgrade()) {
                ed.prompt_save_dialog();
            }
        });
    }
    bar.append(&save_btn);

    let settings_btn = gtk::MenuButton::new();
    settings_btn.set_label("⚙");
    settings_btn.set_always_show_arrow(false);
    settings_btn.add_css_class("action-btn");
    settings_btn.set_tooltip_text(Some("SnipV Preferences"));
    settings_btn.set_popover(Some(&build_settings_popover(settings, editor_weak)));
    bar.append(&settings_btn);

    bar
}

fn build_pen_options_btn(
    canvas: &Rc<EditorCanvas>,
    settings: &Rc<RefCell<SnipSettings>>,
    editor_weak: &Rc<RefCell<Option<std::rc::Weak<EditorWindow>>>>,
) -> gtk::MenuButton {
    let mb = gtk::MenuButton::new();
    mb.add_css_class("tool-btn");
    mb.set_tooltip_text(Some("Pen color & size"));

    let pop = gtk::Popover::new();
    let vbox = gtk::Box::new(gtk::Orientation::Vertical, 8);
    vbox.set_margin_top(8);
    vbox.set_margin_bottom(8);
    vbox.set_margin_start(10);
    vbox.set_margin_end(10);

    let lbl = gtk::Label::new(Some("PEN COLOR"));
    lbl.add_css_class("pref-eyebrow");
    lbl.set_halign(gtk::Align::Start);
    vbox.append(&lbl);

    let row = gtk::Box::new(gtk::Orientation::Horizontal, 6);
    for &(name, color) in PEN_PALETTE {
        let btn = gtk::Button::new();
        btn.add_css_class("swatch-btn");
        btn.set_tooltip_text(Some(name));
        let hex = color.to_hex();
        let css = gtk::CssProvider::new();
        css.load_from_string(&format!("button {{ background-color: {hex}; background-image: none; }}"));
        #[allow(deprecated)]
        btn.style_context().add_provider(&css, gtk::STYLE_PROVIDER_PRIORITY_APPLICATION + 2);

        let c_ref = Rc::clone(canvas);
        let s_ref = Rc::clone(settings);
        let ew = Rc::clone(editor_weak);
        let p_ref = pop.clone();
        btn.connect_clicked(move |_| {
            c_ref.state.borrow_mut().pen_color = color;
            {
                let mut s = s_ref.borrow_mut();
                s.pen_color_hex = color.to_hex();
                let _ = s.save();
            }
            if let Some(ed) = ew.borrow().as_ref().and_then(|w| w.upgrade()) {
                ed.select_tool(ToolKind::Pen);
            }
            p_ref.popdown();
        });
        row.append(&btn);
    }
    vbox.append(&row);

    let sz_lbl = gtk::Label::new(Some("THICKNESS"));
    sz_lbl.add_css_class("pref-eyebrow");
    sz_lbl.set_halign(gtk::Align::Start);
    vbox.append(&sz_lbl);

    let scale = gtk::Scale::with_range(gtk::Orientation::Horizontal, 2.0, 20.0, 1.0);
    scale.set_value(canvas.state.borrow().pen_width);
    scale.set_size_request(180, -1);
    let c_ref = Rc::clone(canvas);
    let s_ref = Rc::clone(settings);
    scale.connect_value_changed(move |sc| {
        let v = sc.value();
        c_ref.state.borrow_mut().pen_width = v;
        let mut s = s_ref.borrow_mut();
        s.pen_width = v;
        let _ = s.save();
    });
    vbox.append(&scale);

    pop.set_child(Some(&vbox));
    mb.set_popover(Some(&pop));
    mb
}

fn build_highlighter_options_btn(
    canvas: &Rc<EditorCanvas>,
    settings: &Rc<RefCell<SnipSettings>>,
    editor_weak: &Rc<RefCell<Option<std::rc::Weak<EditorWindow>>>>,
) -> gtk::MenuButton {
    let mb = gtk::MenuButton::new();
    mb.add_css_class("tool-btn");
    mb.set_tooltip_text(Some("Highlighter color & size"));

    let pop = gtk::Popover::new();
    let vbox = gtk::Box::new(gtk::Orientation::Vertical, 8);
    vbox.set_margin_top(8);
    vbox.set_margin_bottom(8);
    vbox.set_margin_start(10);
    vbox.set_margin_end(10);

    let lbl = gtk::Label::new(Some("HIGHLIGHTER COLOR"));
    lbl.add_css_class("pref-eyebrow");
    lbl.set_halign(gtk::Align::Start);
    vbox.append(&lbl);

    let row = gtk::Box::new(gtk::Orientation::Horizontal, 6);
    for &(name, color) in HIGHLIGHTER_PALETTE {
        let btn = gtk::Button::new();
        btn.add_css_class("swatch-btn");
        btn.set_tooltip_text(Some(name));
        let hex = color.to_hex();
        let css = gtk::CssProvider::new();
        css.load_from_string(&format!("button {{ background-color: {hex}; background-image: none; }}"));
        #[allow(deprecated)]
        btn.style_context().add_provider(&css, gtk::STYLE_PROVIDER_PRIORITY_APPLICATION + 2);

        let c_ref = Rc::clone(canvas);
        let s_ref = Rc::clone(settings);
        let ew = Rc::clone(editor_weak);
        let p_ref = pop.clone();
        btn.connect_clicked(move |_| {
            c_ref.state.borrow_mut().highlighter_color = color;
            {
                let mut s = s_ref.borrow_mut();
                s.highlighter_color_hex = format!("{hex}7A");
                let _ = s.save();
            }
            if let Some(ed) = ew.borrow().as_ref().and_then(|w| w.upgrade()) {
                ed.select_tool(ToolKind::Highlighter);
            }
            p_ref.popdown();
        });
        row.append(&btn);
    }
    vbox.append(&row);

    let sz_lbl = gtk::Label::new(Some("WIDTH"));
    sz_lbl.add_css_class("pref-eyebrow");
    sz_lbl.set_halign(gtk::Align::Start);
    vbox.append(&sz_lbl);

    let scale = gtk::Scale::with_range(gtk::Orientation::Horizontal, 10.0, 48.0, 2.0);
    scale.set_value(canvas.state.borrow().highlighter_width);
    scale.set_size_request(180, -1);
    let c_ref = Rc::clone(canvas);
    let s_ref = Rc::clone(settings);
    scale.connect_value_changed(move |sc| {
        let v = sc.value();
        c_ref.state.borrow_mut().highlighter_width = v;
        let mut s = s_ref.borrow_mut();
        s.highlighter_width = v;
        let _ = s.save();
    });
    vbox.append(&scale);

    pop.set_child(Some(&vbox));
    mb.set_popover(Some(&pop));
    mb
}

fn build_shapes_popover(
    shapes_btn: &gtk::MenuButton,
    editor_weak: &Rc<RefCell<Option<std::rc::Weak<EditorWindow>>>>,
) -> gtk::Popover {
    let pop = gtk::Popover::new();
    let vbox = gtk::Box::new(gtk::Orientation::Vertical, 4);
    vbox.set_margin_top(6);
    vbox.set_margin_bottom(6);
    vbox.set_margin_start(6);
    vbox.set_margin_end(6);

    for (tk, label) in [
        (ToolKind::Arrow, "⬈ Arrow"),
        (ToolKind::Line, "╱ Line"),
        (ToolKind::Rectangle, "▭ Rectangle"),
        (ToolKind::Ellipse, "◯ Circle / Oval"),
        (ToolKind::StepNumber, "① Step Number (1, 2, 3)"),
    ] {
        let btn = gtk::Button::with_label(label);
        btn.add_css_class("tool-btn");
        btn.set_halign(gtk::Align::Fill);
        let ew = Rc::clone(editor_weak);
        let sb = shapes_btn.clone();
        let p_ref = pop.clone();
        btn.connect_clicked(move |_| {
            sb.set_label(label);
            if let Some(ed) = ew.borrow().as_ref().and_then(|w| w.upgrade()) {
                ed.select_tool(tk);
            }
            p_ref.popdown();
        });
        vbox.append(&btn);
    }
    pop.set_child(Some(&vbox));
    pop
}

fn build_blur_popover(
    blur_btn: &gtk::MenuButton,
    editor_weak: &Rc<RefCell<Option<std::rc::Weak<EditorWindow>>>>,
) -> gtk::Popover {
    let pop = gtk::Popover::new();
    let vbox = gtk::Box::new(gtk::Orientation::Vertical, 4);
    vbox.set_margin_top(6);
    vbox.set_margin_bottom(6);
    vbox.set_margin_start(6);
    vbox.set_margin_end(6);

    for (tk, label) in [
        (ToolKind::Blur, "☁ Blur Region"),
        (ToolKind::Pixelate, "▦ Pixelate Mosaic"),
    ] {
        let btn = gtk::Button::with_label(label);
        btn.add_css_class("tool-btn");
        let ew = Rc::clone(editor_weak);
        let bb = blur_btn.clone();
        let p_ref = pop.clone();
        btn.connect_clicked(move |_| {
            bb.set_label(label);
            if let Some(ed) = ew.borrow().as_ref().and_then(|w| w.upgrade()) {
                ed.select_tool(tk);
            }
            p_ref.popdown();
        });
        vbox.append(&btn);
    }
    pop.set_child(Some(&vbox));
    pop
}

fn build_eraser_options_btn(
    canvas: &Rc<EditorCanvas>,
    editor_weak: &Rc<RefCell<Option<std::rc::Weak<EditorWindow>>>>,
) -> gtk::MenuButton {
    let mb = gtk::MenuButton::new();
    mb.add_css_class("tool-btn");
    mb.set_tooltip_text(Some("Erase all ink"));

    let pop = gtk::Popover::new();
    let btn = gtk::Button::with_label("Erase all ink");
    btn.add_css_class("danger-pill");
    let c_ref = Rc::clone(canvas);
    let ew = Rc::clone(editor_weak);
    let p_ref = pop.clone();
    btn.connect_clicked(move |_| {
        let changed = c_ref.state.borrow_mut().doc.erase_all_ink();
        if changed {
            c_ref.queue_draw();
            if let Some(ed) = ew.borrow().as_ref().and_then(|w| w.upgrade()) {
                ed.sync_status();
                ed.schedule_auto_copy();
                ed.show_toast("Erased all ink");
            }
        }
        p_ref.popdown();
    });
    pop.set_child(Some(&btn));
    mb.set_popover(Some(&pop));
    mb
}

fn build_settings_popover(
    settings: &Rc<RefCell<SnipSettings>>,
    editor_weak: &Rc<RefCell<Option<std::rc::Weak<EditorWindow>>>>,
) -> gtk::Popover {
    let pop = gtk::Popover::new();
    let vbox = gtk::Box::new(gtk::Orientation::Vertical, 10);
    vbox.set_margin_top(10);
    vbox.set_margin_bottom(10);
    vbox.set_margin_start(12);
    vbox.set_margin_end(12);
    vbox.set_size_request(260, -1);

    let th_lbl = gtk::Label::new(Some("THEME"));
    th_lbl.add_css_class("pref-eyebrow");
    th_lbl.set_halign(gtk::Align::Start);
    vbox.append(&th_lbl);

    let theme_row = gtk::Box::new(gtk::Orientation::Horizontal, 4);
    let modes = [
        (ThemeMode::Auto, "System"),
        (ThemeMode::Dark, "Dark"),
        (ThemeMode::Light, "Light"),
    ];
    let theme_btns: Rc<RefCell<Vec<(ThemeMode, gtk::Button)>>> = Rc::default();
    for (mode, label) in modes {
        let btn = gtk::Button::with_label(label);
        btn.add_css_class("tool-btn");
        if settings.borrow().theme == mode {
            btn.add_css_class("active");
        }
        let s_ref = Rc::clone(settings);
        let ew = Rc::clone(editor_weak);
        let tb = Rc::clone(&theme_btns);
        btn.connect_clicked(move |_| {
            {
                let mut s = s_ref.borrow_mut();
                s.theme = mode;
                let _ = s.save();
            }
            for (m, b) in tb.borrow().iter() {
                if *m == mode {
                    b.add_css_class("active");
                } else {
                    b.remove_css_class("active");
                }
            }
            if let Some(ed) = ew.borrow().as_ref().and_then(|w| w.upgrade()) {
                ed.refresh_theme();
            }
        });
        theme_row.append(&btn);
        theme_btns.borrow_mut().push((mode, btn));
    }
    vbox.append(&theme_row);

    let ac_cap = gtk::CheckButton::with_label("Auto-copy when snip completes");
    ac_cap.set_active(settings.borrow().auto_copy_on_capture);
    {
        let s_ref = Rc::clone(settings);
        ac_cap.connect_toggled(move |c| {
            let mut s = s_ref.borrow_mut();
            s.auto_copy_on_capture = c.is_active();
            let _ = s.save();
        });
    }
    vbox.append(&ac_cap);

    let ac_edit = gtk::CheckButton::with_label("Auto-copy after edits & crops");
    ac_edit.set_active(settings.borrow().auto_copy_on_edit);
    {
        let s_ref = Rc::clone(settings);
        ac_edit.connect_toggled(move |c| {
            let mut s = s_ref.borrow_mut();
            s.auto_copy_on_edit = c.is_active();
            let _ = s.save();
        });
    }
    vbox.append(&ac_edit);

    pop.set_child(Some(&vbox));
    pop
}

/// Builds a rich sample document showing SnipV's Windows-style annotation tools
/// for headless `--render-preview` visual inspection.
pub fn sample_annotated_document(is_dark: bool, crop_mode: bool) -> (SnipDocument, Option<RectI>) {
    let base = generate_sample_desktop_rgba(920, 560, is_dark);
    let mut doc = SnipDocument::new(base);

    // Highlighter across text line (Multiply keeps dark text crisp!)
    doc.push_annotation(Annotation::Highlighter {
        points: vec![(132.0, 182.0), (520.0, 182.0)],
        color: Color::rgba(1.0, 0.92, 0.23, 0.48),
        width: 22.0,
    });
    // Blur over the secret code
    doc.push_annotation(Annotation::Blur {
        rect: RectF {
            x: 245.0,
            y: 196.0,
            w: 170.0,
            h: 24.0,
        },
        radius: 10,
    });
    // Rectangle callout
    doc.push_annotation(Annotation::Rectangle {
        rect: RectF {
            x: 112.0,
            y: 114.0,
            w: 440.0,
            h: 48.0,
        },
        color: Color::rgb(0.231, 0.510, 0.965),
        width: 3.5,
        fill: None,
        radius: 8.0,
    });
    // Arrow pointing at release notes
    doc.push_annotation(Annotation::Arrow {
        start: (640.0, 320.0),
        end: (455.0, 232.0),
        color: Color::rgb(0.937, 0.267, 0.267),
        width: 4.0,
    });
    // Pen freehand flourish
    doc.push_annotation(Annotation::Pen {
        points: vec![
            (130.0, 340.0),
            (220.0, 310.0),
            (310.0, 365.0),
            (410.0, 330.0),
        ],
        color: Color::rgb(0.133, 0.773, 0.369),
        width: 4.5,
    });
    // Step numbers
    doc.push_annotation(Annotation::StepNumber {
        center: (96.0, 136.0),
        number: 1,
        color: Color::rgb(0.937, 0.267, 0.267),
        radius: 15.0,
    });
    doc.push_annotation(Annotation::StepNumber {
        center: (660.0, 326.0),
        number: 2,
        color: Color::rgb(0.231, 0.510, 0.965),
        radius: 15.0,
    });
    // Text callout
    doc.push_annotation(Annotation::Text {
        pos: (580.0, 354.0),
        text: "Crop keeps all ink!".to_string(),
        color: Color::rgb(0.98, 0.98, 0.98),
        font_size: 16.0,
        pill_bg: true,
    });

    let crop = if crop_mode {
        Some(RectI::new(82, 70, 690, 355))
    } else {
        None
    };
    (doc, crop)
}
