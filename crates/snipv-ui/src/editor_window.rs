use crate::canvas::{CanvasCallbacks, CanvasState, EditorCanvas, OcrOverlayState};
use crate::icons::{
    Icon, IconView, arrow_size_preview, icon, icon_button, icon_label_button,
};
use crate::recorder::VideoReviewBox;
use crate::render::{
    BorderStyle, export_document_png_bytes, generate_sample_desktop_rgba, load_rgba_from_file,
    render_document_surface_with_border, save_document_to_file,
};
use crate::shell::{GlassTracker, ShellBridge, runtime_dir, sync_capture_mode_gsettings};
use crate::theme::{
    EDITOR_H, EDITOR_W, apply_theme_classes, dynamic_css, resolve_is_dark,
};
use chrono::Local;
use gtk::prelude::*;
use gtk::subclass::prelude::*;
use gtk::{gdk, gio, glib};
use snipv_core::{
    ARROW_SIZE_PRESETS, Annotation, CaptureKind, CaptureMode, Color, DEFAULT_ARROW_WIDTH,
    HIGHLIGHTER_PALETTE, MAX_ARROW_WIDTH, MIN_ARROW_WIDTH, OcrDocument, PEN_PALETTE, RectF, RectI,
    RgbaBuffer, SnipDocument, SnipSettings, ThemeMode, ToolKind, parse_tesseract_tsv,
    sample_ocr_document,
};
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

type EditorWeak = Rc<RefCell<Option<std::rc::Weak<EditorWindow>>>>;

const SHAPE_TOOLS: [ToolKind; 5] = [
    ToolKind::Arrow,
    ToolKind::Line,
    ToolKind::Rectangle,
    ToolKind::Ellipse,
    ToolKind::StepNumber,
];
const REDACT_TOOLS: [ToolKind; 2] = [ToolKind::Blur, ToolKind::Pixelate];

fn tool_icon(tool: ToolKind) -> Icon {
    match tool {
        ToolKind::Select => Icon::Cursor,
        ToolKind::Pen => Icon::Pen,
        ToolKind::Highlighter => Icon::Highlighter,
        ToolKind::Arrow => Icon::Arrow,
        ToolKind::Line => Icon::Line,
        ToolKind::Rectangle => Icon::Rect,
        ToolKind::Ellipse => Icon::Ellipse,
        ToolKind::Text => Icon::Text,
        ToolKind::Blur => Icon::Blur,
        ToolKind::Pixelate => Icon::Pixelate,
        ToolKind::StepNumber => Icon::Step,
        ToolKind::Eraser => Icon::Eraser,
        ToolKind::Crop => Icon::Crop,
        ToolKind::ColorPicker => Icon::Picker,
    }
}

/// One short, friendly line telling the user what the current tool does.
fn tool_hint(tool: ToolKind, hl_straight: bool) -> &'static str {
    match tool {
        ToolKind::Select => "Click something you added to select it · drag to move · Delete removes it",
        ToolKind::Pen => "Draw on the picture",
        ToolKind::Highlighter => {
            if hl_straight {
                "Drag across text for a neat straight highlight · open ▾ for freehand"
            } else {
                "Drag to highlight freehand · hold Shift for a straight line"
            }
        }
        ToolKind::Arrow => "Drag to draw an arrow · click an existing arrow to move or adjust · hold Shift to keep straight",
        ToolKind::Line => "Drag to draw a line · click an existing line to move or adjust · hold Shift to keep straight",
        ToolKind::Rectangle => "Drag to draw a box · click its border to move or resize · hold Shift for a square",
        ToolKind::Ellipse => "Drag to draw an oval · click its edge to move or resize · hold Shift for a circle",
        ToolKind::StepNumber => "Click to place numbered steps: 1, 2, 3 …",
        ToolKind::Text => "Click anywhere to type · click existing text to edit · Esc leaves Text tool",
        ToolKind::Blur => "Drag over anything you want to hide · click a blur box to move or resize",
        ToolKind::Pixelate => "Drag over anything you want to hide · click a box to move or resize",
        ToolKind::Eraser => "Click or drag over something you added to remove it",
        ToolKind::Crop => "Drag the corners to choose what to keep · Enter to crop · Esc to cancel",
        ToolKind::ColorPicker => "Click a colour to copy its code",
    }
}

/// Progressive responsive toolbar states: reclaims spacing and text labels first,
/// then folds capture setup controls into `»`, and only then hides editing tools one by one
/// in reverse order of everyday importance.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
#[repr(u8)]
enum ResponsiveStep {
    Full = 0,
    CompactSpacing = 1,
    IconOnlyCopy = 2,
    IconOnlyNew = 3,
    HideDelay = 4,
    HideArea = 5,
    HideKind = 6,
    HidePicker = 7,
    HideOcr = 8,
    HideSelect = 9,
    HideEraser = 10,
    HideHighlighter = 11,
    HideCrop = 12,
    HideRedact = 13,
    HideText = 14,
}

impl ResponsiveStep {
    const ALL: [Self; 15] = [
        Self::Full,
        Self::CompactSpacing,
        Self::IconOnlyCopy,
        Self::IconOnlyNew,
        Self::HideDelay,
        Self::HideArea,
        Self::HideKind,
        Self::HidePicker,
        Self::HideOcr,
        Self::HideSelect,
        Self::HideEraser,
        Self::HideHighlighter,
        Self::HideCrop,
        Self::HideRedact,
        Self::HideText,
    ];

    fn uses_compact_spacing(self) -> bool {
        self >= Self::CompactSpacing
    }
    fn copy_icon_only(self) -> bool {
        self >= Self::IconOnlyCopy
    }
    fn new_icon_only(self) -> bool {
        self >= Self::IconOnlyNew
    }
    fn hides_delay(self) -> bool {
        self >= Self::HideDelay
    }
    fn hides_area(self) -> bool {
        self >= Self::HideArea
    }
    fn hides_kind(self) -> bool {
        self >= Self::HideKind
    }
    fn hides_picker(self) -> bool {
        self >= Self::HidePicker
    }
    fn hides_ocr(self) -> bool {
        self >= Self::HideOcr
    }
    fn hides_select(self) -> bool {
        self >= Self::HideSelect
    }
    fn hides_eraser(self) -> bool {
        self >= Self::HideEraser
    }
    fn hides_highlighter(self) -> bool {
        self >= Self::HideHighlighter
    }
    fn hides_crop(self) -> bool {
        self >= Self::HideCrop
    }
    fn hides_redact(self) -> bool {
        self >= Self::HideRedact
    }
    fn hides_text(self) -> bool {
        self >= Self::HideText
    }
    fn shows_sep1(self) -> bool {
        !self.hides_text() || !self.hides_redact() || !self.hides_select()
    }
    fn shows_sep2(self) -> bool {
        !self.hides_crop() || !self.hides_picker() || !self.hides_ocr()
    }
    fn shows_overflow(self) -> bool {
        self >= Self::HideDelay
    }
}

mod responsive_bar {
    use super::*;

    #[derive(Default)]
    pub struct ResponsiveBarPriv {
        pub child: RefCell<Option<gtk::Widget>>,
        pub on_allocate: RefCell<Option<Box<dyn Fn(i32)>>>,
        pub last_width: Cell<i32>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for ResponsiveBarPriv {
        const NAME: &'static str = "SnippitResponsiveBar";
        type Type = ResponsiveBar;
        type ParentType = gtk::Widget;
    }

    impl ObjectImpl for ResponsiveBarPriv {
        fn dispose(&self) {
            if let Some(child) = self.child.borrow_mut().take() {
                child.unparent();
            }
        }
    }

    impl WidgetImpl for ResponsiveBarPriv {
        fn request_mode(&self) -> gtk::SizeRequestMode {
            gtk::SizeRequestMode::ConstantSize
        }

        fn measure(&self, orientation: gtk::Orientation, for_size: i32) -> (i32, i32, i32, i32) {
            let Some(child) = self.child.borrow().clone() else {
                return (0, 0, -1, -1);
            };
            let (cmin, cnat, _, _) = child.measure(orientation, for_size);
            match orientation {
                gtk::Orientation::Horizontal => (460.min(cmin.max(460)), cnat.max(460), -1, -1),
                gtk::Orientation::Vertical => (cmin, cnat, -1, -1),
                _ => (cmin, cnat, -1, -1),
            }
        }

        fn size_allocate(&self, width: i32, height: i32, baseline: i32) {
            let Some(child) = self.child.borrow().clone() else {
                return;
            };
            let (cmin, _, _, _) = child.measure(gtk::Orientation::Horizontal, height);
            child.size_allocate(&gtk::Allocation::new(0, 0, width.max(cmin), height), baseline);
            if width > 0 && self.last_width.get() != width {
                self.last_width.set(width);
                if let Some(cb) = self.on_allocate.borrow().as_ref() {
                    cb(width);
                }
            }
        }
    }

    glib::wrapper! {
        pub struct ResponsiveBar(ObjectSubclass<ResponsiveBarPriv>)
            @extends gtk::Widget,
            @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget;
    }

    impl ResponsiveBar {
        pub fn new(child: &impl IsA<gtk::Widget>) -> Self {
            let obj: Self = glib::Object::new();
            obj.set_overflow(gtk::Overflow::Hidden);
            let w: gtk::Widget = child.clone().upcast();
            w.set_parent(&obj);
            *obj.imp().child.borrow_mut() = Some(w);
            obj
        }

        pub fn set_on_allocate(&self, cb: impl Fn(i32) + 'static) {
            *self.imp().on_allocate.borrow_mut() = Some(Box::new(cb));
        }
    }
}

pub struct EditorWindow {
    pub win: gtk::Window,
    pub frame: gtk::Box,
    pub canvas: Rc<EditorCanvas>,
    body_stack: gtk::Stack,
    video_review: Rc<VideoReviewBox>,
    toolbar_box: gtk::Box,
    photo_strip: gtk::Widget,
    photo_actions: Vec<gtk::Widget>,
    shell: ShellBridge,
    settings: Rc<RefCell<SnipSettings>>,
    dyn_css: gtk::CssProvider,
    crop_bar: gtk::Box,
    crop_size_lbl: gtk::Label,
    text_bar: gtk::Box,
    text_status_lbl: gtk::Label,
    text_copy_sel_btn: gtk::Button,
    text_copy_all_btn: gtk::Button,
    text_redact_btn: gtk::Button,
    text_install_btn: gtk::Button,
    text_scan_btn: gtk::Button,
    shapes_bar: gtk::Box,
    shapes_bar_dismissed: Cell<bool>,
    outline_dot: gtk::Box,
    fill_dot: gtk::Box,
    dim_lbl: gtk::Label,
    hint_lbl: gtk::Label,
    zoom_btn: gtk::Button,
    undo_btn: gtk::Button,
    redo_btn: gtk::Button,
    toast_lbl: gtk::Label,
    toast_rev: gtk::Revealer,
    toast_gen: Rc<Cell<u64>>,
    copy_debounce: Rc<RefCell<Option<glib::SourceId>>>,
    copy_gen: Arc<AtomicU64>,
    ocr_gen: Rc<Cell<u64>>,
    /// The size we last asked the window to take, and the size it then really got. If the
    /// window is no longer either of those, the user resized it by hand.
    auto_size_asked: Cell<Option<(i32, i32)>>,
    auto_size_got: Rc<Cell<Option<(i32, i32)>>>,
    auto_size_gen: Rc<Cell<u64>>,
    auto_size_settling: Rc<Cell<bool>>,
    /// (tools that light this control up, the control)
    tool_marks: Rc<RefCell<Vec<(Vec<ToolKind>, gtk::Widget)>>>,
    shape_icon: IconView,
    redact_icon: IconView,
    pen_icon: IconView,
    hl_icon: IconView,
    text_icon: IconView,
    area_icon: IconView,
    last_shape: Cell<ToolKind>,
    last_redact: Cell<ToolKind>,
    capture_kind: Cell<CaptureKind>,
    capture_mode: Cell<CaptureMode>,
    new_btn: gtk::Button,
    new_lbl: gtk::Label,
    photo_kind_btn: gtk::Button,
    video_kind_btn: gtk::Button,
    area_menu: gtk::MenuButton,
    delay_menu: gtk::MenuButton,
    sync_delay: Rc<dyn Fn(u32)>,
    freeform_area_item: gtk::Button,
    kind_seg: gtk::Box,
    copy_btn: gtk::Button,
    copy_lbl: gtk::Label,
    overflow_menu: gtk::MenuButton,
    step_now: Cell<ResponsiveStep>,
    hl_split: gtk::Widget,
    eraser_split: gtk::Widget,
    sep1: gtk::Widget,
    select_btn: gtk::Widget,
    text_split: gtk::Widget,
    redact_split: gtk::Widget,
    sep2: gtk::Widget,
    crop_btn: gtk::Widget,
    picker_btn: gtk::Widget,
    /// Tool to return to after a crop is applied or cancelled.
    tool_before_crop: Cell<ToolKind>,
    pub pen_menu: gtk::MenuButton,
    pub hl_menu: gtk::MenuButton,
    pub shapes_menu: gtk::MenuButton,
    pub arrow_menu_btn: gtk::MenuButton,
    pub redact_menu: gtk::MenuButton,
    pub eraser_menu: gtk::MenuButton,
    pub settings_menu: gtk::MenuButton,
    on_new_snip: Rc<dyn Fn(CaptureKind, CaptureMode)>,
    glass: Option<Rc<GlassTracker>>,
    ext_warned: Cell<bool>,
}

impl EditorWindow {
    pub fn new(
        app: Option<&gtk::Application>,
        shell: ShellBridge,
        settings: Rc<RefCell<SnipSettings>>,
        dyn_css: gtk::CssProvider,
        initial_doc: SnipDocument,
        on_new_snip: Rc<dyn Fn(CaptureKind, CaptureMode)>,
    ) -> Rc<Self> {
        let win = gtk::Window::builder()
            .title("Snippit")
            .default_width(EDITOR_W)
            .default_height(EDITOR_H)
            .decorated(true)
            .hide_on_close(true)
            .icon_name("local.snipv.ui")
            .build();
        win.set_size_request(480, 260);
        if let Some(a) = app {
            win.set_application(Some(a));
        }
        win.add_css_class("snipv-window");
        // An invisible title bar keeps the system's shadow, rounded corners and resize edges
        // while our own slim titlebar + toolbar act cleanly inside the frame.
        let no_titlebar = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        no_titlebar.set_visible(false);
        win.set_titlebar(Some(&no_titlebar));

        let is_dark = resolve_is_dark(settings.borrow().theme);
        apply_theme_classes(&win, is_dark);

        let frame = gtk::Box::new(gtk::Orientation::Vertical, 0);
        frame.add_css_class("snipv-frame");
        frame.set_overflow(gtk::Overflow::Hidden);

        // Slim Windows-style title bar: app logo + "Snippit" on the left, Min / Max / Close on the right.
        let title_row = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        title_row.add_css_class("snipv-titlebar");
        let logo_view = IconView::new_sized(Icon::AppLogo, 18, 18);
        let title_lbl = gtk::Label::new(Some("Snippit"));
        title_lbl.add_css_class("sv-title-label");
        let title_spacer = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        title_spacer.set_hexpand(true);
        let min_btn = icon_button(Icon::WinMinimize, "Minimize");
        min_btn.add_css_class("sv-win-btn");
        {
            let w = win.clone();
            min_btn.connect_clicked(move |_| w.minimize());
        }
        let max_iv = IconView::new(Icon::WinMaximize);
        let max_btn = gtk::Button::new();
        max_btn.set_child(Some(&max_iv.widget));
        max_btn.add_css_class("sv-win-btn");
        max_btn.set_tooltip_text(Some("Maximize"));
        {
            let w = win.clone();
            max_btn.connect_clicked(move |_| {
                if w.is_maximized() {
                    w.unmaximize();
                } else {
                    w.maximize();
                }
            });
        }
        {
            let iv = max_iv.clone();
            let mb = max_btn.clone();
            win.connect_maximized_notify(move |w| {
                if w.is_maximized() {
                    iv.set_icon(Icon::WinRestore);
                    mb.set_tooltip_text(Some("Restore"));
                } else {
                    iv.set_icon(Icon::WinMaximize);
                    mb.set_tooltip_text(Some("Maximize"));
                }
            });
        }
        let close_btn = icon_button(Icon::Close, "Close");
        close_btn.add_css_class("sv-win-btn");
        close_btn.add_css_class("close");
        {
            let w = win.clone();
            close_btn.connect_clicked(move |_| w.close());
        }
        title_row.append(&logo_view.widget);
        title_row.append(&title_lbl);
        title_row.append(&title_spacer);
        title_row.append(&min_btn);
        title_row.append(&max_btn);
        title_row.append(&close_btn);
        let title_handle = gtk::WindowHandle::new();
        title_handle.set_child(Some(&title_row));

        // Crop size + Cancel / Crop. These sit in the bottom bar (in place of the hint), not
        // floating over the picture: floating, they covered the bottom-middle crop handle
        // and a grab for that handle pressed Cancel instead.
        let crop_bar = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        crop_bar.add_css_class("crop-inline");
        crop_bar.set_halign(gtk::Align::Center);
        crop_bar.set_valign(gtk::Align::Center);
        crop_bar.set_visible(false);

        let crop_size_lbl = gtk::Label::new(Some("0 × 0"));
        crop_size_lbl.add_css_class("sv-status-label");
        let crop_cancel_btn = icon_label_button(Icon::Close, "Cancel");
        crop_cancel_btn.add_css_class("sv-secondary");
        crop_cancel_btn.add_css_class("compact");
        crop_cancel_btn.add_css_class("inline");
        crop_cancel_btn.set_tooltip_text(Some("Keep the whole picture (Esc)"));
        let crop_apply_btn = icon_label_button(Icon::Check, "Crop");
        crop_apply_btn.add_css_class("sv-primary");
        crop_apply_btn.add_css_class("compact");
        crop_apply_btn.add_css_class("inline");
        crop_apply_btn.set_tooltip_text(Some("Crop to the selected area (Enter)"));
        crop_bar.append(&crop_size_lbl);
        crop_bar.append(&crop_cancel_btn);
        crop_bar.append(&crop_apply_btn);

        // Floating Text actions (OCR) bar
        let text_bar = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        text_bar.add_css_class("text-actions-bar");
        text_bar.set_halign(gtk::Align::Center);
        text_bar.set_valign(gtk::Align::End);
        text_bar.set_visible(false);

        let text_status_lbl = gtk::Label::new(Some("Reading text…"));
        text_status_lbl.add_css_class("sv-status-label");
        let text_copy_sel_btn = icon_label_button(Icon::Copy, "Copy selected");
        text_copy_sel_btn.add_css_class("sv-primary");
        text_copy_sel_btn.add_css_class("compact");
        text_copy_sel_btn.set_visible(false);
        let text_copy_all_btn = icon_label_button(Icon::Copy, "Copy all text");
        text_copy_all_btn.add_css_class("sv-secondary");
        text_copy_all_btn.add_css_class("compact");
        let text_redact_btn = icon_label_button(Icon::Blur, "Quick redact");
        text_redact_btn.add_css_class("sv-secondary");
        text_redact_btn.add_css_class("compact");
        text_redact_btn.set_tooltip_text(Some("Hide email addresses and phone numbers"));
        let text_install_btn = icon_label_button(Icon::Copy, "Copy install command");
        text_install_btn.add_css_class("sv-primary");
        text_install_btn.add_css_class("compact");
        text_install_btn.set_visible(false);
        let text_done_btn = icon_button(Icon::Close, "Close text actions (Esc)");
        text_done_btn.add_css_class("sv-btn");
        text_done_btn.add_css_class("small");

        text_bar.append(&text_status_lbl);
        text_bar.append(&text_copy_sel_btn);
        text_bar.append(&text_copy_all_btn);
        text_bar.append(&text_redact_btn);
        text_bar.append(&text_install_btn);
        text_bar.append(&text_done_btn);

        // Toast
        let toast_rev = gtk::Revealer::builder()
            .transition_type(gtk::RevealerTransitionType::Crossfade)
            .transition_duration(160)
            .reveal_child(false)
            .halign(gtk::Align::Center)
            .valign(gtk::Align::Start)
            .can_target(false)
            .build();
        let toast_box = gtk::Box::new(gtk::Orientation::Horizontal, 7);
        toast_box.add_css_class("toast-pill");
        toast_box.append(&icon(Icon::Check));
        let toast_lbl = gtk::Label::new(None);
        toast_box.append(&toast_lbl);
        toast_rev.set_child(Some(&toast_box));

        let undo_btn = icon_button(Icon::Undo, "Undo (Ctrl+Z)");
        undo_btn.add_css_class("sv-btn");
        let redo_btn = icon_button(Icon::Redo, "Redo (Ctrl+Y)");
        redo_btn.add_css_class("sv-btn");

        let toast_gen = Rc::new(Cell::new(0u64));
        let copy_debounce: Rc<RefCell<Option<glib::SourceId>>> = Rc::default();
        let copy_gen = Arc::new(AtomicU64::new(0));
        let ocr_gen = Rc::new(Cell::new(0u64));

        // Canvas callbacks are wired to the editor through a late-bound weak reference
        let editor_weak: EditorWeak = Rc::default();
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
                            ed.crop_size_lbl.set_text(&format!("{} × {}", r.w, r.h));
                        }
                    }
                }),
            },
        );
        {
            let s = settings.borrow();
            let mut cs = canvas.state.borrow_mut();
            cs.session.pen_color = s.pen_color();
            cs.session.pen_width = s.pen_width;
            cs.session.arrow_width = s.arrow_width;
            cs.session.shape_fill = s.shape_fill();
            cs.session.highlighter_color = s.highlighter_color();
            cs.session.highlighter_width = s.highlighter_width;
            cs.session.highlighter_straight = s.highlighter_straight;
            cs.session.font_size = s.text_font_size;
            cs.session.text_pill_bg = s.text_pill_bg;
            cs.session.blur_radius = s.blur_radius;
            cs.session.pixelate_block_size = s.pixelate_block_size;
            cs.border = s.snip_border.then(|| BorderStyle {
                color: s.border_color(),
                width: s.snip_border_width,
            });
        }
        canvas.overlay.add_overlay(&text_bar);

        let body_stack = gtk::Stack::new();
        body_stack.set_hexpand(true);
        body_stack.set_vexpand(true);
        body_stack.set_hhomogeneous(false);
        body_stack.set_vhomogeneous(false);

        let video_review = VideoReviewBox::new(&win, {
            let ew = Rc::clone(&editor_weak);
            move |msg| with_editor(&ew, |ed| ed.show_toast(msg))
        });

        let pen_icon = IconView::new(Icon::Pen);
        pen_icon.set_accent(Some(canvas.state.borrow().session.pen_color));
        let hl_icon = IconView::new(Icon::Highlighter);
        hl_icon.set_accent(Some(canvas.state.borrow().session.highlighter_color));
        let shape_icon = IconView::new(Icon::Shapes);
        shape_icon.set_accent(Some(canvas.state.borrow().session.pen_color));
        let text_icon = IconView::new(Icon::Text);
        text_icon.set_accent(Some(canvas.state.borrow().session.pen_color));
        let redact_icon = IconView::new(Icon::Blur);
        let initial_cap_mode = settings.borrow().last_capture_mode;
        let area_icon = IconView::new(capture_mode_icon(initial_cap_mode));

        let tool_marks: Rc<RefCell<Vec<(Vec<ToolKind>, gtk::Widget)>>> = Rc::default();
        let tier_idle_queued = Rc::new(Cell::new(false));
        let tier_latest_width = Rc::new(Cell::new(EDITOR_W));

        let pen_shared = InkShared::new(InkKind::Pen, &canvas, &settings);

        let tb = build_toolbar(ToolbarParts {
            win: &win,
            canvas: &canvas,
            settings: &settings,
            tool_marks: &tool_marks,
            pen_shared: &pen_shared,
            pen_icon: &pen_icon,
            hl_icon: &hl_icon,
            shape_icon: &shape_icon,
            text_icon: &text_icon,
            redact_icon: &redact_icon,
            area_icon: &area_icon,
            undo_btn: &undo_btn,
            redo_btn: &redo_btn,
            editor_weak: &editor_weak,
        });

        let (shapes_bar, outline_dot, fill_dot, arrow_menu_btn) = build_shapes_subbar(
            &canvas,
            &settings,
            &pen_shared,
            &tool_marks,
            &editor_weak,
        );
        canvas.overlay.add_overlay(&shapes_bar);

        // Home launch pane (when opened without an immediate capture)
        let home_pane = gtk::Box::new(gtk::Orientation::Vertical, 6);
        home_pane.add_css_class("sv-home-pane");
        home_pane.set_hexpand(true);
        home_pane.set_vexpand(true);
        home_pane.set_valign(gtk::Align::Fill);
        let home_center = gtk::Box::new(gtk::Orientation::Vertical, 6);
        home_center.set_valign(gtk::Align::Center);
        home_center.set_halign(gtk::Align::Center);
        home_center.set_vexpand(true);
        let home_title = gtk::Label::new(None);
        home_title.set_markup("Press <b>Super + Shift + S</b> to start a snip");
        home_title.add_css_class("sv-home-title");
        home_title.set_wrap(true);
        home_title.set_justify(gtk::Justification::Center);
        let home_sub = gtk::Label::new(Some(
            "Super + Shift + R to record screen · or click + New above · Ctrl+O to open a picture",
        ));
        home_sub.add_css_class("sv-home-sub");
        home_sub.set_wrap(true);
        home_sub.set_justify(gtk::Justification::Center);
        home_center.append(&home_title);
        home_center.append(&home_sub);
        home_pane.append(&home_center);

        // Bottom status strip: size · what the tool does · zoom
        let statusbar = gtk::CenterBox::new();
        statusbar.add_css_class("sv-status");
        let dim_lbl = gtk::Label::new(Some(""));
        dim_lbl.add_css_class("sv-status-label");
        dim_lbl.set_tooltip_text(Some("Size of the picture in pixels"));
        let hint_lbl = gtk::Label::new(Some(""));
        hint_lbl.add_css_class("sv-status-label");
        hint_lbl.set_ellipsize(gtk::pango::EllipsizeMode::End);
        hint_lbl.set_margin_start(16);
        hint_lbl.set_margin_end(16);

        let zoom_box = gtk::Box::new(gtk::Orientation::Horizontal, 2);
        let zoom_out = icon_button(Icon::Minus, "Zoom out (Pinch or Ctrl+scroll)");
        zoom_out.add_css_class("sv-btn");
        zoom_out.add_css_class("small");
        let zoom_btn = gtk::Button::with_label("100%");
        zoom_btn.add_css_class("sv-btn");
        zoom_btn.add_css_class("small");
        zoom_btn.add_css_class("text");
        zoom_btn.set_tooltip_text(Some("Switch between filling the window and true size (Ctrl+0)"));
        let zoom_in = icon_button(Icon::Plus, "Zoom in (Pinch or Ctrl+scroll)");
        zoom_in.add_css_class("sv-btn");
        zoom_in.add_css_class("small");
        zoom_box.append(&zoom_out);
        zoom_box.append(&zoom_btn);
        zoom_box.append(&zoom_in);

        statusbar.set_start_widget(Some(&dim_lbl));
        let status_center = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        status_center.append(&hint_lbl);
        status_center.append(&crop_bar);
        statusbar.set_center_widget(Some(&status_center));
        statusbar.set_end_widget(Some(&zoom_box));

        let photo_pane = gtk::Box::new(gtk::Orientation::Vertical, 0);
        photo_pane.set_hexpand(true);
        photo_pane.set_vexpand(true);
        photo_pane.append(&canvas.overlay);
        photo_pane.append(&statusbar);

        body_stack.add_named(&home_pane, Some("home"));
        body_stack.add_named(&photo_pane, Some("photo"));
        body_stack.add_named(&video_review.root, Some("video"));
        body_stack.set_visible_child_name("photo");

        let body_overlay = gtk::Overlay::new();
        body_overlay.set_hexpand(true);
        body_overlay.set_vexpand(true);
        body_overlay.set_child(Some(&body_stack));
        body_overlay.add_overlay(&toast_rev);

        frame.append(&title_handle);
        frame.append(&tb.bar);
        frame.append(&body_overlay);
        win.set_child(Some(&frame));

        let glass = Some(GlassTracker::new(shell.clone(), &win, &frame, 14.0));

        let ed = Rc::new(Self {
            win: win.clone(),
            frame,
            canvas: Rc::clone(&canvas),
            body_stack,
            video_review,
            toolbar_box: tb.toolbar_box,
            photo_strip: tb.strip,
            photo_actions: tb.photo_actions,
            shell,
            settings,
            dyn_css,
            crop_bar: crop_bar.clone(),
            crop_size_lbl,
            text_bar: text_bar.clone(),
            text_status_lbl,
            text_copy_sel_btn: text_copy_sel_btn.clone(),
            text_copy_all_btn: text_copy_all_btn.clone(),
            text_redact_btn: text_redact_btn.clone(),
            text_install_btn: text_install_btn.clone(),
            text_scan_btn: tb.text_scan_btn,
            shapes_bar,
            shapes_bar_dismissed: Cell::new(false),
            outline_dot,
            fill_dot,
            dim_lbl,
            hint_lbl,
            zoom_btn: zoom_btn.clone(),
            undo_btn: undo_btn.clone(),
            redo_btn: redo_btn.clone(),
            toast_lbl,
            toast_rev,
            toast_gen,
            copy_debounce,
            copy_gen,
            ocr_gen,
            auto_size_asked: Cell::new(None),
            auto_size_got: Rc::new(Cell::new(None)),
            auto_size_gen: Rc::new(Cell::new(0)),
            auto_size_settling: Rc::new(Cell::new(false)),
            tool_marks,
            shape_icon,
            redact_icon,
            pen_icon,
            hl_icon,
            text_icon,
            area_icon,
            last_shape: Cell::new(ToolKind::Arrow),
            last_redact: Cell::new(ToolKind::Blur),
            capture_kind: Cell::new(CaptureKind::Photo),
            capture_mode: Cell::new(initial_cap_mode),
            new_btn: tb.new_btn,
            new_lbl: tb.new_lbl,
            photo_kind_btn: tb.photo_kind_btn,
            video_kind_btn: tb.video_kind_btn,
            area_menu: tb.area_menu,
            delay_menu: tb.delay_menu,
            sync_delay: tb.sync_delay,
            freeform_area_item: tb.freeform_area_item,
            kind_seg: tb.kind_seg,
            copy_btn: tb.copy_btn,
            copy_lbl: tb.copy_lbl,
            overflow_menu: tb.overflow_menu,
            step_now: Cell::new(ResponsiveStep::Full),
            hl_split: tb.hl_split,
            eraser_split: tb.eraser_split,
            sep1: tb.sep1,
            select_btn: tb.select_btn,
            text_split: tb.text_split,
            redact_split: tb.redact_split,
            sep2: tb.sep2,
            crop_btn: tb.crop_btn,
            picker_btn: tb.picker_btn,
            tool_before_crop: Cell::new(ToolKind::Pen),
            pen_menu: tb.pen_menu,
            hl_menu: tb.hl_menu,
            shapes_menu: tb.shapes_menu,
            arrow_menu_btn,
            redact_menu: tb.redact_menu,
            eraser_menu: tb.eraser_menu,
            settings_menu: tb.settings_menu,
            on_new_snip,
            glass,
            ext_warned: Cell::new(false),
        });
        *editor_weak.borrow_mut() = Some(Rc::downgrade(&ed));

        {
            let ew = Rc::clone(&editor_weak);
            let queued = Rc::clone(&tier_idle_queued);
            let latest_w = Rc::clone(&tier_latest_width);
            tb.resp_bar.set_on_allocate(move |w| {
                latest_w.set(w);
                if queued.replace(true) {
                    return;
                }
                let ew = Rc::clone(&ew);
                let q = Rc::clone(&queued);
                let lw = Rc::clone(&latest_w);
                glib::idle_add_local_once(move || {
                    q.set(false);
                    with_editor(&ew, |ed| ed.update_responsive_width(lw.get()));
                });
            });
        }
        ed.sync_shape_dots();
        ed.set_capture_kind(CaptureKind::Photo);

        {
            let ed_ref = Rc::clone(&ed);
            crop_apply_btn.connect_clicked(move |_| ed_ref.apply_crop());
        }
        {
            let ed_ref = Rc::clone(&ed);
            crop_cancel_btn.connect_clicked(move |_| ed_ref.cancel_crop());
        }
        {
            let ed_ref = Rc::clone(&ed);
            text_copy_sel_btn.connect_clicked(move |_| ed_ref.copy_selected_ocr_text());
        }
        {
            let ed_ref = Rc::clone(&ed);
            text_copy_all_btn.connect_clicked(move |_| ed_ref.copy_all_ocr_text());
        }
        {
            let ed_ref = Rc::clone(&ed);
            text_redact_btn.connect_clicked(move |_| ed_ref.quick_redact_ocr());
        }
        {
            let ed_ref = Rc::clone(&ed);
            text_install_btn.connect_clicked(move |_| {
                ed_ref
                    .shell
                    .copy_text("sudo dnf install tesseract tesseract-langpack-nor");
                ed_ref.show_toast("Command copied — paste it in Terminal");
            });
        }
        {
            let ed_ref = Rc::clone(&ed);
            text_done_btn.connect_clicked(move |_| ed_ref.close_text_actions());
        }
        {
            let ed_ref = Rc::clone(&ed);
            undo_btn.connect_clicked(move |_| ed_ref.undo());
        }
        {
            let ed_ref = Rc::clone(&ed);
            redo_btn.connect_clicked(move |_| ed_ref.redo());
        }
        {
            let ed_ref = Rc::clone(&ed);
            zoom_out.connect_clicked(move |_| {
                ed_ref.canvas.zoom_by(1.0 / 1.25);
                ed_ref.sync_status();
            });
        }
        {
            let ed_ref = Rc::clone(&ed);
            zoom_in.connect_clicked(move |_| {
                ed_ref.canvas.zoom_by(1.25);
                ed_ref.sync_status();
            });
        }
        {
            let ed_ref = Rc::clone(&ed);
            zoom_btn.connect_clicked(move |_| ed_ref.fit_view());
        }

        // Keyboard shortcuts (same as Windows Snipping Tool, plus single-letter tool keys)
        let keys = gtk::EventControllerKey::new();
        {
            let ed_ref = Rc::clone(&ed);
            keys.connect_key_pressed(move |_, key, _, mods| {
                let ctrl = mods.contains(gdk::ModifierType::CONTROL_MASK);
                let shift = mods.contains(gdk::ModifierType::SHIFT_MASK);
                let alt = mods.contains(gdk::ModifierType::ALT_MASK);
                // Never steal keys while the user is typing text (even if focus slipped off text_view).
                let active_text = ed_ref.canvas.state.borrow().active_text.is_some();
                let typing = active_text
                    || gtk::prelude::GtkWindowExt::focus(&ed_ref.win).is_some_and(|w| {
                        w.is::<gtk::Text>() || w.is::<gtk::Entry>() || w.is::<gtk::TextView>()
                    });
                if active_text
                    && !gtk::prelude::GtkWindowExt::focus(&ed_ref.win)
                        .is_some_and(|w| w.is::<gtk::TextView>())
                {
                    ed_ref.canvas.refocus_active_text();
                }
                if typing {
                    return glib::Propagation::Proceed;
                }
                let lower = key.to_lower();
                // While on the Home launch screen, only New snip and Open picture apply.
                if ed_ref.is_home() {
                    match (ctrl, lower) {
                        (true, gdk::Key::n) => {
                            (ed_ref.on_new_snip)(
                                ed_ref.capture_kind.get(),
                                ed_ref.capture_mode.get(),
                            );
                        }
                        (true, gdk::Key::o) => ed_ref.open_picture_dialog(),
                        _ => return glib::Propagation::Proceed,
                    }
                    return glib::Propagation::Stop;
                }
                // While a video is showing, the picture underneath is hidden: its tools,
                // undo, save and print must not react. Only what makes sense for a video does.
                if ed_ref.is_video() {
                    match (ctrl, lower) {
                        (true, gdk::Key::c) => ed_ref.video_review.copy_file(),
                        (true, gdk::Key::n) => {
                            (ed_ref.on_new_snip)(
                                ed_ref.capture_kind.get(),
                                ed_ref.capture_mode.get(),
                            );
                        }
                        (true, gdk::Key::o) => ed_ref.open_picture_dialog(),
                        (true, gdk::Key::s) => {
                            ed_ref.show_toast("Already saved · find it with Show in folder")
                        }
                        (false, gdk::Key::space) | (false, gdk::Key::k) => {
                            ed_ref.video_review.toggle_play()
                        }
                        _ => return glib::Propagation::Proceed,
                    }
                    return glib::Propagation::Stop;
                }
                if ctrl {
                    match lower {
                        gdk::Key::c => {
                            if !ed_ref.copy_selected_ocr_text_if_any() {
                                ed_ref.copy_to_clipboard();
                            }
                        }
                        gdk::Key::s => ed_ref.prompt_save_dialog(),
                        gdk::Key::n => {
                            (ed_ref.on_new_snip)(
                                ed_ref.capture_kind.get(),
                                ed_ref.capture_mode.get(),
                            );
                        }
                        gdk::Key::o => ed_ref.open_picture_dialog(),
                        gdk::Key::p => ed_ref.print(),
                        gdk::Key::z if shift => ed_ref.redo(),
                        gdk::Key::z => ed_ref.undo(),
                        gdk::Key::y => ed_ref.redo(),
                        gdk::Key::r => ed_ref.select_tool(ToolKind::Crop),
                        gdk::Key::_0 | gdk::Key::KP_0 => ed_ref.fit_view(),
                        gdk::Key::plus | gdk::Key::equal | gdk::Key::KP_Add => {
                            ed_ref.canvas.zoom_by(1.25);
                            ed_ref.sync_status();
                        }
                        gdk::Key::minus | gdk::Key::KP_Subtract => {
                            ed_ref.canvas.zoom_by(1.0 / 1.25);
                            ed_ref.sync_status();
                        }
                        _ => return glib::Propagation::Proceed,
                    }
                    return glib::Propagation::Stop;
                }
                if key == gdk::Key::Delete || key == gdk::Key::BackSpace {
                    // Only when the selection is visible, so Delete never removes
                    // something the user cannot see is selected.
                    let deleted = ed_ref
                        .canvas
                        .state
                        .borrow_mut()
                        .session
                        .delete_visible_selection();
                    if deleted {
                        ed_ref.canvas.queue_draw();
                        ed_ref.sync_status();
                        ed_ref.schedule_auto_copy();
                    }
                    return glib::Propagation::Stop;
                }
                let in_crop = ed_ref.canvas.state.borrow().session.tool == ToolKind::Crop;
                if key == gdk::Key::Return || key == gdk::Key::KP_Enter {
                    if in_crop {
                        ed_ref.apply_crop();
                        return glib::Propagation::Stop;
                    }
                    let on_button = gtk::prelude::GtkWindowExt::focus(&ed_ref.win).is_some_and(|w| {
                        w.is::<gtk::Button>()
                            || w.is::<gtk::ToggleButton>()
                            || w.is::<gtk::MenuButton>()
                    });
                    if !on_button {
                        let cleared = {
                            let mut st = ed_ref.canvas.state.borrow_mut();
                            st.session.has_visible_selection() && st.session.clear_selection()
                        };
                        if cleared {
                            ed_ref.canvas.queue_draw();
                            ed_ref.sync_status();
                            return glib::Propagation::Stop;
                        }
                    }
                }
                if key == gdk::Key::Escape {
                    if ed_ref.text_bar.is_visible() {
                        ed_ref.close_text_actions();
                    } else if in_crop {
                        ed_ref.cancel_crop();
                    } else {
                        let was_text_armed = {
                            let mut st = ed_ref.canvas.state.borrow_mut();
                            st.pending_text_pt = None;
                            let _ = st.session.clear_selection();
                            st.session.tool == ToolKind::Text
                        };
                        if was_text_armed {
                            ed_ref.select_tool(ToolKind::Select);
                        } else {
                            ed_ref.canvas.queue_draw();
                            ed_ref.sync_status();
                        }
                    }
                    return glib::Propagation::Stop;
                }
                // Typing right after clicking away to finish a text box starts a new label at the clicked spot.
                if !ctrl
                    && !alt
                    && ed_ref.canvas.state.borrow().session.tool == ToolKind::Text
                    && ed_ref.canvas.state.borrow().pending_text_pt.is_some()
                {
                    if let Some(ch) = key.to_unicode().filter(|c| !c.is_control()) {
                        ed_ref.canvas.begin_text_at_pending_and_insert(ch);
                        return glib::Propagation::Stop;
                    }
                }
                // Tool keys: plain letter, or Alt+letter like Windows (Alt+B pen, Alt+H, Alt+E).
                let tool = match lower {
                    gdk::Key::v => Some(ToolKind::Select),
                    gdk::Key::p => Some(ToolKind::Pen),
                    gdk::Key::b if alt => Some(ToolKind::Pen),
                    gdk::Key::h => Some(ToolKind::Highlighter),
                    gdk::Key::e => Some(ToolKind::Eraser),
                    gdk::Key::a => Some(ToolKind::Arrow),
                    gdk::Key::l => Some(ToolKind::Line),
                    gdk::Key::r => Some(ToolKind::Rectangle),
                    gdk::Key::o => Some(ToolKind::Ellipse),
                    gdk::Key::n => Some(ToolKind::StepNumber),
                    gdk::Key::t => Some(ToolKind::Text),
                    gdk::Key::b => Some(ToolKind::Blur),
                    gdk::Key::x => Some(ToolKind::Pixelate),
                    gdk::Key::c => Some(ToolKind::Crop),
                    gdk::Key::i => Some(ToolKind::ColorPicker),
                    _ => None,
                };
                if let Some(t) = tool {
                    ed_ref.select_tool(t);
                    return glib::Propagation::Stop;
                }
                glib::Propagation::Proceed
            });
        }
        win.add_controller(keys);

        {
            let ed_ref = Rc::clone(&ed);
            win.connect_close_request(move |_| {
                // The window is only hidden when closed; a playing video must not keep
                // sounding from an invisible window.
                ed_ref.video_review.pause();
                if let Some(g) = &ed_ref.glass {
                    g.stop();
                }
                glib::Propagation::Proceed
            });
        }

        ed.select_tool(ToolKind::Pen);
        ed.sync_status();
        ed.publish_layout_for_tests();
        ed
    }

    /// Test runs only (`SNIPV_TEST_LAYOUT=<file>`, set by tools/headless/run.sh): a few times
    /// a second, writes where every named control and the picture are inside the window, so
    /// real-input scenarios can click "Crop" or a spot on the picture instead of guessing
    /// screen coordinates. Does nothing in normal use.
    fn publish_layout_for_tests(self: &Rc<Self>) {
        let Some(path) = std::env::var_os("SNIPV_TEST_LAYOUT") else {
            return;
        };
        let weak = Rc::downgrade(self);
        glib::timeout_add_local(std::time::Duration::from_millis(150), move || {
            let Some(ed) = weak.upgrade() else {
                return glib::ControlFlow::Break;
            };
            if !ed.win.is_mapped() {
                return glib::ControlFlow::Continue;
            }
            let mut items = Vec::new();
            let mut stack: Vec<gtk::Widget> = vec![ed.frame.clone().upcast()];
            while let Some(w) = stack.pop() {
                if !w.is_mapped() {
                    continue;
                }
                let mut child = w.first_child();
                while let Some(c) = child {
                    child = c.next_sibling();
                    stack.push(c);
                }
                // Tooltip, else a button's label, else a name given on purpose in the code.
                let name = w
                    .tooltip_text()
                    .map(|t| t.to_string())
                    .or_else(|| {
                        w.downcast_ref::<gtk::Button>()
                            .and_then(|b| b.label())
                            .map(|l| l.to_string())
                    })
                    .or_else(|| {
                        let n = w.widget_name().to_string();
                        (!n.starts_with("Gtk") && !n.is_empty()).then_some(n)
                    });
                let Some(name) = name.filter(|n| !n.is_empty()) else {
                    continue;
                };
                if let Some(b) = w.compute_bounds(&ed.win) {
                    items.push(serde_json::json!({
                        "name": name, "x": b.x(), "y": b.y(), "w": b.width(), "h": b.height(),
                        "sensitive": w.is_sensitive(),
                    }));
                }
            }
            let (image, zoom) = {
                let s = ed.canvas.state.borrow();
                let (cw, ch) = (ed.canvas.da.width() as f64, ed.canvas.da.height() as f64);
                (s.viewport(cw, ch).image_rect_on_widget(), s.zoom_percent(cw, ch))
            };
            let canvas = ed.canvas.da.compute_bounds(&ed.win);
            let (cx, cy) = canvas.map(|b| (b.x() as f64, b.y() as f64)).unwrap_or((0.0, 0.0));
            let doc = serde_json::json!({
                "window": { "w": ed.win.width(), "h": ed.win.height(),
                            "maximized": ed.win.is_maximized() },
                "video": ed.is_video(),
                "video_readout": ed.video_review.readout_text(),
                "zoom": zoom,
                "image": { "x": cx + image.0, "y": cy + image.1, "w": image.2, "h": image.3 },
                "items": items,
            });
            let tmp = std::path::PathBuf::from(&path).with_extension("tmp");
            if std::fs::write(&tmp, doc.to_string()).is_ok() {
                let _ = std::fs::rename(&tmp, &path);
            }
            glib::ControlFlow::Continue
        });
    }

    /// A fresh snip arrives: show it, and (like Windows) copy it and file it in Screenshots
    /// straight away so nothing is lost even if the window is closed without saving.
    pub fn load_capture(&self, buf: RgbaBuffer) {
        self.show_picture(buf);
        let (auto_copy, auto_save) = {
            let s = self.settings.borrow();
            (s.auto_copy_on_capture, s.auto_save)
        };
        let copied = auto_copy && self.copy_quiet();
        let saved = auto_save && self.save_to_screenshots().is_some();
        match (copied, saved) {
            (true, true) => self.show_toast("Copied · saved in Screenshots"),
            (true, false) => self.show_toast("Copied to clipboard"),
            (false, true) => self.show_toast("Saved in Screenshots"),
            (false, false) => {}
        }
    }

    /// An existing picture was opened for editing (no automatic copy or save).
    pub fn load_picture(&self, buf: RgbaBuffer) {
        self.show_picture(buf);
    }

    pub fn is_home(&self) -> bool {
        self.body_stack.visible_child_name().as_deref() == Some("home")
    }

    pub fn is_video(&self) -> bool {
        self.body_stack.visible_child_name().as_deref() == Some("video")
    }

    /// Shows the compact Windows-style launch window (only capture controls + Settings).
    pub fn show_home(&self) {
        self.video_review.pause();
        self.close_text_actions();
        self.show_crop_controls(false);
        self.shapes_bar.set_visible(false);
        self.body_stack.set_visible_child_name("home");
        self.apply_responsive_step(ResponsiveStep::Full);
        if self.window_may_be_resized() {
            self.request_window_size(560, 280);
        }
        self.present();
    }

    /// Cancel / Crop take the hint's place in the bottom bar while cropping.
    fn show_crop_controls(&self, on: bool) {
        self.crop_bar.set_visible(on);
        self.hint_lbl.set_visible(!on);
    }

    pub fn load_video(&self, path: &std::path::Path) {
        self.close_text_actions();
        self.show_crop_controls(false);
        self.shapes_bar.set_visible(false);
        self.body_stack.set_visible_child_name("video");
        self.apply_responsive_step(ResponsiveStep::Full);
        self.video_review.load_file(path);
        // A video needs room whatever picture was open before (the window may be hugging
        // a tiny snip).
        if self.window_may_be_resized() {
            self.request_window_size(EDITOR_W, EDITOR_H);
        }
        self.present();
        let name = path
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("recording");
        self.show_toast(&format!("Saved {name}"));
    }

    fn show_picture(&self, buf: RgbaBuffer) {
        self.video_review.pause();
        self.close_text_actions();
        self.copy_gen.fetch_add(1, Ordering::AcqRel);
        if let Some(id) = self.copy_debounce.borrow_mut().take() {
            id.remove();
        }
        self.body_stack.set_visible_child_name("photo");
        let (img_w, img_h) = (buf.width, buf.height);
        let tool = {
            let mut s = self.canvas.state.borrow_mut();
            s.session.doc = SnipDocument::new(buf);
            s.reset_view();
            s.session.cancel_crop_mode();
            s.session.preview = None;
            if s.session.tool == ToolKind::Crop {
                self.tool_before_crop.get()
            } else {
                s.session.tool
            }
        };
        self.show_crop_controls(false);
        self.select_tool(tool);
        self.size_window_for_image(img_w, img_h, true);
        let est_w = self.auto_size_asked.get().map(|(w, _)| w).unwrap_or(EDITOR_W);
        self.update_responsive_width(est_w);
        self.canvas.queue_draw();
        self.sync_status();
        self.present();
    }

    /// Writes the current picture into the Screenshots folder with a timestamped name.
    fn save_to_screenshots(&self) -> Option<std::path::PathBuf> {
        use std::io::Write;

        let dir = self.settings.borrow().save_dir.clone();
        std::fs::create_dir_all(&dir).ok()?;
        let doc = self.canvas.state.borrow().session.doc.clone();
        let border = self.border_style();
        let png = match export_document_png_bytes(&doc, border) {
            Ok(bytes) => bytes,
            Err(e) => {
                eprintln!("snipv auto-save encode failed: {e}");
                return None;
            }
        };
        let base = Local::now().format("Screenshot_%Y-%m-%d_%H-%M-%S").to_string();
        let mut n = 1u32;
        loop {
            let name = if n == 1 {
                format!("{base}.png")
            } else {
                format!("{base}_{n}.png")
            };
            let candidate = dir.join(name);
            match std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&candidate)
            {
                Ok(mut file) => {
                    if let Err(e) = file.write_all(&png) {
                        let _ = std::fs::remove_file(&candidate);
                        eprintln!("snipv auto-save write failed: {e}");
                        return None;
                    }
                    return Some(candidate);
                }
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists && n < 10_000 => {
                    n += 1;
                }
                Err(e) => {
                    eprintln!("snipv auto-save failed: {e}");
                    return None;
                }
            }
        }
    }

    pub fn open_picture_dialog(self: &Rc<Self>) {
        self.canvas.commit_pending_text();
        let filter = gtk::FileFilter::new();
        filter.set_name(Some("Pictures"));
        filter.add_mime_type("image/*");
        let filters = gio::ListStore::new::<gtk::FileFilter>();
        filters.append(&filter);
        let dialog = gtk::FileDialog::builder()
            .title("Open a picture")
            .initial_folder(&gio::File::for_path(&self.settings.borrow().save_dir))
            .filters(&filters)
            .build();
        let me = Rc::clone(self);
        dialog.open(Some(&self.win), gio::Cancellable::NONE, move |res| {
            if let Some(path) = res.ok().and_then(|f| f.path()) {
                match load_rgba_from_file(&path) {
                    Ok(buf) => me.load_picture(buf),
                    Err(_) => me.show_toast("That file could not be opened as a picture"),
                }
            }
        });
    }

    pub fn open_screenshots_folder(&self) {
        let dir = self.settings.borrow().save_dir.clone();
        let _ = std::fs::create_dir_all(&dir);
        gtk::FileLauncher::new(Some(&gio::File::for_path(&dir))).launch(
            Some(&self.win),
            gio::Cancellable::NONE,
            |_| {},
        );
    }

    /// Shares the current picture using GNOME's app chooser ("Open With / Share").
    pub fn share_picture(&self) {
        if self.is_video() {
            // Share what is on screen: the video, not the hidden picture.
            if let Some(p) = self.video_review.current_path() {
                let launcher = gtk::FileLauncher::new(Some(&gio::File::for_path(&p)));
                launcher.set_always_ask(true);
                launcher.launch(Some(&self.win), gio::Cancellable::NONE, |_| {});
            }
            return;
        }
        self.canvas.commit_pending_text();
        let doc = self.canvas.state.borrow().session.doc.clone();
        let border = self.border_style();
        let Ok(png) = export_document_png_bytes(&doc, border) else {
            self.show_toast("Could not prepare the picture to share");
            return;
        };
        let dir = runtime_dir().join("share");
        let _ = std::fs::create_dir_all(&dir);
        sweep_stale_share_files();
        let name = format!(
            "Snippit_{}_{}.png",
            Local::now().format("%Y-%m-%d_%H-%M-%S"),
            glib::monotonic_time()
        );
        let path = dir.join(name);
        let written = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)
            .and_then(|mut f| std::io::Write::write_all(&mut f, &png));
        if written.is_err() {
            let _ = std::fs::remove_file(&path);
            self.show_toast("Could not prepare the picture to share");
            return;
        }
        let launcher = gtk::FileLauncher::new(Some(&gio::File::for_path(&path)));
        launcher.set_always_ask(true);
        launcher.launch(Some(&self.win), gio::Cancellable::NONE, |_| {});
    }

    /// Prints the picture with everything drawn on it, scaled to fit one page.
    pub fn print(&self) {
        if self.is_video() {
            self.show_toast("Printing is for pictures");
            return;
        }
        self.canvas.commit_pending_text();
        let doc = self.canvas.state.borrow().session.doc.clone();
        let Ok(surface) = render_document_surface_with_border(&doc, None, self.border_style()) else {
            self.show_toast("Could not prepare the picture for printing");
            return;
        };
        let op = gtk::PrintOperation::new();
        op.set_n_pages(1);
        op.set_job_name("Snippit screenshot");
        op.connect_draw_page(move |_, ctx, _| {
            let cr = ctx.cairo_context();
            let (pw, ph) = (ctx.width(), ctx.height());
            let (iw, ih) = (surface.width() as f64, surface.height() as f64);
            if iw < 1.0 || ih < 1.0 {
                return;
            }
            let scale = (pw / iw).min(ph / ih);
            cr.translate((pw - iw * scale) * 0.5, (ph - ih * scale) * 0.5);
            cr.scale(scale, scale);
            let _ = cr.set_source_surface(&surface, 0.0, 0.0);
            let _ = cr.paint();
        });
        if let Err(e) = op.run(gtk::PrintOperationAction::PrintDialog, Some(&self.win)) {
            eprintln!("snipv print failed: {e}");
            self.show_toast("Printing did not start");
        }
    }

    /// The window is left alone while it is maximized, full-screen or snapped to a side:
    /// its size then belongs to the desktop, not to us.
    fn window_may_be_resized(&self) -> bool {
        if self.win.is_maximized() || self.win.is_fullscreen() {
            return false;
        }
        let tiled = self
            .win
            .surface()
            .and_then(|s| s.downcast::<gdk::Toplevel>().ok())
            .is_some_and(|t| {
                t.state().intersects(
                    gdk::ToplevelState::TILED
                        | gdk::ToplevelState::LEFT_TILED
                        | gdk::ToplevelState::RIGHT_TILED
                        | gdk::ToplevelState::TOP_TILED
                        | gdk::ToplevelState::BOTTOM_TILED,
                )
            });
        !tiled
    }

    /// Did the user give the window a size of their own since we last sized it?
    fn user_resized_window(&self) -> bool {
        if !self.win.is_visible() || self.auto_size_settling.get() {
            return false;
        }
        let now = (self.win.width(), self.win.height());
        let near = |a: (i32, i32), b: (i32, i32)| (a.0 - b.0).abs() <= 4 && (a.1 - b.1).abs() <= 4;
        match (self.auto_size_asked.get(), self.auto_size_got.get()) {
            (None, _) => false,
            (Some(asked), None) => !near(now, asked) && now.0 > 0,
            (Some(asked), Some(got)) => !near(now, asked) && !near(now, got),
        }
    }

    fn request_window_size(&self, w: i32, h: i32) {
        let my_gen = self.auto_size_gen.get().wrapping_add(1);
        self.auto_size_gen.set(my_gen);
        self.auto_size_asked.set(Some((w, h)));
        self.auto_size_got.set(None);
        self.auto_size_settling.set(true);
        self.win.set_default_size(w, h);
        // Shortly after, note the size the window really got (the desktop may round or
        // limit it), so that is not mistaken for a resize by hand.
        let got = Rc::clone(&self.auto_size_got);
        let gen_rc = Rc::clone(&self.auto_size_gen);
        let settling = Rc::clone(&self.auto_size_settling);
        let win = self.win.clone();
        glib::timeout_add_local_once(std::time::Duration::from_millis(350), move || {
            if gen_rc.get() != my_gen {
                return;
            }
            if win.is_mapped() && win.width() > 0 {
                if got.get().is_none() {
                    got.set(Some((win.width(), win.height())));
                }
                settling.set(false);
            } else if win.is_visible() {
                let ticks = Rc::new(Cell::new(0u8));
                glib::timeout_add_local(std::time::Duration::from_millis(100), move || {
                    if gen_rc.get() != my_gen {
                        return glib::ControlFlow::Break;
                    }
                    let n = ticks.get().saturating_add(1);
                    ticks.set(n);
                    if win.is_mapped() && win.width() > 0 {
                        if got.get().is_none() {
                            got.set(Some((win.width(), win.height())));
                        }
                        settling.set(false);
                        return glib::ControlFlow::Break;
                    }
                    if n >= 6 || !win.is_visible() {
                        settling.set(false);
                        return glib::ControlFlow::Break;
                    }
                    glib::ControlFlow::Continue
                });
            } else {
                settling.set(false);
            }
        });
    }

    /// Makes the window hug the picture, like Windows Snipping Tool.
    ///
    /// `fresh` = a new picture arrived (snip, opened file): always hug. Otherwise (crop,
    /// crop undo/redo) hug only if the user has not resized the window by hand; a size they
    /// chose is kept, and the picture simply fills it.
    fn size_window_for_image(&self, img_w: u32, img_h: u32, fresh: bool) {
        if !self.window_may_be_resized() {
            return;
        }
        if !fresh && self.user_resized_window() {
            return;
        }
        let display = gtk::prelude::WidgetExt::display(&self.win);
        // The screen the window is on (falls back to the first one before it is shown).
        let monitor = self
            .win
            .surface()
            .and_then(|s| display.monitor_at_surface(&s))
            .or_else(|| {
                display
                    .monitors()
                    .item(0)
                    .and_then(|m| m.downcast::<gdk::Monitor>().ok())
            });
        let (mon_w, mon_h, scale) = monitor
            .map(|m| {
                let g = m.geometry();
                (g.width(), g.height(), m.scale())
            })
            .unwrap_or((1920, 1080, 1.0));
        // Slim titlebar (34) + toolbar (47) + status bar (37) + frame border (2), so a snip
        // that fits opens at exact 100 %.
        let chrome_h = 120;
        let pad = (crate::canvas::CANVAS_PADDING * 2.0) as i32 + 2;
        let min_w = 520;
        let min_h = 280;
        let (w, h) = snipv_core::fit_window_for_image(
            img_w, img_h, scale, mon_w, mon_h, min_w, min_h, pad, chrome_h,
        );
        self.request_window_size(w, h);
    }

    /// Puts the window out of the way without closing anything: the picture, its drawings
    /// and undo history stay as they are and come back with `present()`.
    pub fn tuck_away(&self) {
        self.video_review.pause();
        self.stop_glass();
        self.win.set_visible(false);
    }

    pub fn stop_glass(&self) {
        if let Some(g) = &self.glass {
            g.stop();
        }
    }

    /// Clears frosted glass and drops window opacity to 0 synchronously so a 0-alpha
    /// frame commits before GTK unmaps, keeping the window invisible even if GNOME animates.
    pub fn hide_for_capture(&self) {
        self.stop_glass();
        self.win.set_opacity(0.0);
    }

    fn warn_if_extension_outdated(&self) {
        if self.ext_warned.get() {
            return;
        }
        if self.shell.has_shell_bridge() && self.shell.extension_version().unwrap_or(0) < 2 {
            self.ext_warned.set(true);
            self.show_toast("Log out and back in once so GNOME loads the updated capture layer");
        }
    }

    pub fn present(&self) {
        let is_dark = resolve_is_dark(self.settings.borrow().theme);
        apply_theme_classes(&self.win, is_dark);
        self.dyn_css
            .load_from_string(&dynamic_css(&self.settings.borrow(), is_dark));
        self.win.set_opacity(1.0);
        self.win.present();
        if !self.is_home() {
            self.canvas.da.grab_focus();
        }
        if let Some(g) = &self.glass {
            g.start();
        }
        self.warn_if_extension_outdated();
    }

    pub fn select_tool(&self, tool: ToolKind) {
        self.close_text_actions();
        let prev = self.canvas.state.borrow().session.tool;
        if tool == ToolKind::Crop && prev != ToolKind::Crop {
            self.tool_before_crop.set(prev);
        }
        self.canvas.set_tool(tool);

        if SHAPE_TOOLS.contains(&tool) {
            self.last_shape.set(tool);
            self.shapes_bar_dismissed.set(false);
        }
        if REDACT_TOOLS.contains(&tool) {
            self.last_redact.set(tool);
            self.redact_icon.set_icon(tool_icon(tool));
        }

        if tool == ToolKind::Crop {
            if let Some(r) = self.canvas.state.borrow().session.crop_rect {
                self.crop_size_lbl.set_text(&format!("{} × {}", r.w, r.h));
            }
        }
        self.show_crop_controls(tool == ToolKind::Crop);

        for (tools, widget) in self.tool_marks.borrow().iter() {
            if tools.contains(&tool) {
                widget.add_css_class("active");
            } else {
                widget.remove_css_class("active");
            }
        }
        self.sync_shapes_bar_visibility();
        let hl_straight = self.canvas.state.borrow().session.highlighter_straight;
        self.hint_lbl.set_text(tool_hint(tool, hl_straight));
    }

    fn sync_shapes_bar_visibility(&self) {
        let s = self.canvas.state.borrow();
        let show = !self.is_home()
            && !self.is_video()
            && !self.text_bar.is_visible()
            && SHAPE_TOOLS.contains(&s.session.tool)
            && !self.shapes_bar_dismissed.get();
        self.shapes_bar.set_visible(show);
    }

    fn toggle_shapes_from_button(&self) {
        let cur = self.canvas.state.borrow().session.tool;
        if SHAPE_TOOLS.contains(&cur) {
            let new_dismissed = !self.shapes_bar_dismissed.get();
            self.shapes_bar_dismissed.set(new_dismissed);
            self.sync_shapes_bar_visibility();
        } else {
            self.shapes_bar_dismissed.set(false);
            self.select_tool(self.last_shape());
        }
    }

    pub fn set_capture_kind(&self, kind: CaptureKind) {
        self.capture_kind.set(kind);
        let is_video = kind == CaptureKind::Video;
        if is_video {
            self.video_kind_btn.add_css_class("active");
            self.photo_kind_btn.remove_css_class("active");
            self.new_btn.set_tooltip_text(Some("Start a new screen recording (Win+Shift+R)"));
            self.freeform_area_item.set_visible(false);
            if self.capture_mode.get() == CaptureMode::Freeform {
                self.set_capture_mode(CaptureMode::Rectangle);
            }
        } else {
            self.photo_kind_btn.add_css_class("active");
            self.video_kind_btn.remove_css_class("active");
            self.new_btn.set_tooltip_text(Some("Take a new snip (Win+Shift+S or Ctrl+N)"));
            self.freeform_area_item.set_visible(true);
        }
    }

    pub fn set_capture_mode(&self, mode: CaptureMode) {
        self.capture_mode.set(mode);
        self.area_icon.set_icon(capture_mode_icon(mode));
        {
            let mut s = self.settings.borrow_mut();
            s.last_capture_mode = mode;
            let _ = s.save();
        }
        sync_capture_mode_gsettings(mode);
    }

    fn update_responsive_width(&self, width: i32) {
        if width <= 0 {
            return;
        }
        if !self.body_stack.visible_child_name().as_deref().is_some_and(|n| n == "photo") {
            return;
        }
        for step in ResponsiveStep::ALL {
            self.apply_responsive_step(step);
            let (min_w, _, _, _) = self.toolbar_box.measure(gtk::Orientation::Horizontal, -1);
            if min_w <= width {
                return;
            }
        }
    }

    fn apply_responsive_step(&self, step: ResponsiveStep) {
        self.step_now.set(step);
        let in_photo = self.body_stack.visible_child_name().as_deref() == Some("photo");
        if step.uses_compact_spacing() && in_photo {
            self.toolbar_box.add_css_class("compact");
        } else {
            self.toolbar_box.remove_css_class("compact");
        }
        if !in_photo {
            self.photo_strip.set_visible(false);
            for w in &self.photo_actions {
                w.set_visible(false);
            }
            self.new_lbl.set_visible(true);
            self.new_btn.remove_css_class("icon-only");
            self.copy_lbl.set_visible(true);
            self.copy_btn.remove_css_class("icon-only");
            self.overflow_menu.set_visible(false);
            self.kind_seg.set_visible(true);
            self.area_menu.set_visible(true);
            self.delay_menu.set_visible(true);
            return;
        }

        self.photo_strip.set_visible(true);
        for w in &self.photo_actions {
            w.set_visible(true);
        }

        let copy_icon_only = step.copy_icon_only();
        self.copy_lbl.set_visible(!copy_icon_only);
        if copy_icon_only {
            self.copy_btn.add_css_class("icon-only");
        } else {
            self.copy_btn.remove_css_class("icon-only");
        }

        let new_icon_only = step.new_icon_only();
        self.new_lbl.set_visible(!new_icon_only);
        if new_icon_only {
            self.new_btn.add_css_class("icon-only");
        } else {
            self.new_btn.remove_css_class("icon-only");
        }

        self.delay_menu.set_visible(!step.hides_delay());
        self.area_menu.set_visible(!step.hides_area());
        self.kind_seg.set_visible(!step.hides_kind());

        self.picker_btn.set_visible(!step.hides_picker());
        self.text_scan_btn.set_visible(!step.hides_ocr());
        self.select_btn.set_visible(!step.hides_select());
        self.eraser_split.set_visible(!step.hides_eraser());
        self.hl_split.set_visible(!step.hides_highlighter());
        self.crop_btn.set_visible(!step.hides_crop());
        self.redact_split.set_visible(!step.hides_redact());
        self.text_split.set_visible(!step.hides_text());
        self.sep1.set_visible(step.shows_sep1());
        self.sep2.set_visible(step.shows_sep2());
        self.overflow_menu.set_visible(step.shows_overflow());
    }

    fn sync_shape_dots(&self) {
        let (outline, fill) = {
            let s = self.canvas.state.borrow();
            (s.session.pen_color, s.session.shape_fill)
        };
        let o_css = gtk::CssProvider::new();
        o_css.load_from_string(&format!(
            ".color-dot {{ background-color: {}; background-image: none; }}",
            outline.to_hex()
        ));
        #[allow(deprecated)]
        self.outline_dot
            .style_context()
            .add_provider(&o_css, gtk::STYLE_PROVIDER_PRIORITY_APPLICATION + 3);

        if let Some(fc) = fill {
            self.fill_dot.remove_css_class("dot-none");
            let f_css = gtk::CssProvider::new();
            f_css.load_from_string(&format!(
                ".color-dot {{ background-color: {}; background-image: none; }}",
                fc.to_hex()
            ));
            #[allow(deprecated)]
            self.fill_dot
                .style_context()
                .add_provider(&f_css, gtk::STYLE_PROVIDER_PRIORITY_APPLICATION + 3);
        } else {
            self.fill_dot.add_css_class("dot-none");
            let empty_css = gtk::CssProvider::new();
            #[allow(deprecated)]
            self.fill_dot
                .style_context()
                .add_provider(&empty_css, gtk::STYLE_PROVIDER_PRIORITY_APPLICATION + 3);
        }
    }

    pub fn refresh_highlighter_hint(&self) {
        let (tool, hl_straight) = {
            let s = self.canvas.state.borrow();
            (s.session.tool, s.session.highlighter_straight)
        };
        if tool == ToolKind::Highlighter {
            self.hint_lbl.set_text(tool_hint(tool, hl_straight));
        }
    }

    pub fn last_shape(&self) -> ToolKind {
        self.last_shape.get()
    }

    pub fn last_redact(&self) -> ToolKind {
        self.last_redact.get()
    }

    pub fn set_crop_rect(&self, rect: RectI) {
        self.canvas.state.borrow_mut().session.crop_rect = Some(rect);
        self.crop_size_lbl.set_text(&format!("{} × {}", rect.w, rect.h));
        self.canvas.queue_draw();
    }

    /// The cropped area becomes the picture you keep working on. Ctrl+Z brings the full
    /// picture (and everything drawn on it) back.
    pub fn apply_crop(&self) {
        self.canvas.commit_pending_text();
        let applied = self.canvas.state.borrow_mut().apply_active_crop();
        let (return_tool, doc_w, doc_h) = {
            let s = self.canvas.state.borrow();
            (
                s.session.tool_before_crop,
                s.session.doc.width(),
                s.session.doc.height(),
            )
        };
        self.select_tool(return_tool);
        if applied {
            self.size_window_for_image(doc_w, doc_h, false);
            self.show_toast("Cropped · Ctrl+Z brings the full picture back");
            self.schedule_auto_copy();
        }
        self.canvas.queue_draw();
        self.sync_status();
    }

    pub fn cancel_crop(&self) {
        self.canvas.state.borrow_mut().session.cancel_crop_mode();
        let return_tool = self.canvas.state.borrow().session.tool_before_crop;
        self.select_tool(return_tool);
        self.canvas.queue_draw();
    }

    /// Zoom button / Ctrl+0: fill the window, or — if it already fills — true size.
    pub fn fit_view(&self) {
        let (w, h) = (self.canvas.da.width() as f64, self.canvas.da.height() as f64);
        self.canvas
            .state
            .borrow_mut()
            .toggle_fill_or_actual_size(w, h);
        self.canvas.queue_draw();
        self.sync_status();
    }

    pub fn undo(&self) {
        self.step_history(false);
    }

    pub fn redo(&self) {
        self.step_history(true);
    }

    /// One step back or forward via `EditorSession::step_history`.
    fn step_history(&self, forward: bool) {
        let (changed, base_changed, reset_crop_only, next_tool, crop_after) = {
            let mut s = self.canvas.state.borrow_mut();
            let (changed, base_changed, reset_crop_only) = s.session.step_history(forward);
            if base_changed {
                s.reset_view();
            }
            (
                changed,
                base_changed,
                reset_crop_only,
                s.session.tool,
                s.session.crop_rect,
            )
        };
        if reset_crop_only {
            if let Some(r) = crop_after {
                self.crop_size_lbl.set_text(&format!("{} × {}", r.w, r.h));
            }
            self.canvas.queue_draw();
            return;
        }
        if next_tool != ToolKind::Crop {
            self.select_tool(next_tool);
        }
        if changed {
            if base_changed {
                let (doc_w, doc_h) = {
                    let s = self.canvas.state.borrow();
                    (s.session.doc.width(), s.session.doc.height())
                };
                self.size_window_for_image(doc_w, doc_h, false);
                self.show_toast(if forward {
                    "Cropped again"
                } else {
                    "Crop undone · full picture is back"
                });
            }
            self.canvas.queue_draw();
            self.sync_status();
            self.schedule_auto_copy();
        }
    }

    pub fn copy_to_clipboard(&self) {
        self.canvas.commit_pending_text();
        if self.copy_quiet() {
            self.show_toast("Copied to clipboard");
        } else {
            self.show_toast("Could not copy to the clipboard");
        }
    }

    fn border_style(&self) -> Option<BorderStyle> {
        let s = self.settings.borrow();
        s.snip_border.then(|| BorderStyle {
            color: s.border_color(),
            width: s.snip_border_width,
        })
    }

    pub fn sync_border(&self) {
        let border = self.border_style();
        self.canvas.state.borrow_mut().border = border;
        self.canvas.queue_draw();
        self.schedule_auto_copy();
    }

    fn copy_quiet(&self) -> bool {
        self.copy_gen.fetch_add(1, Ordering::AcqRel);
        if let Some(id) = self.copy_debounce.borrow_mut().take() {
            id.remove();
        }
        let doc = self.canvas.state.borrow().session.doc.clone();
        let border = self.border_style();
        match export_document_png_bytes(&doc, border) {
            Ok(png) => self.shell.copy_png_bytes(&png),
            Err(e) => {
                eprintln!("snipv copy failed: {e}");
                false
            }
        }
    }

    /// Keeps the clipboard up to date after edits, but waits until the user pauses so the
    /// work never interrupts drawing.
    pub fn schedule_auto_copy(&self) {
        if !self.settings.borrow().auto_copy_on_edit || self.canvas.state.borrow().is_drawing() {
            return;
        }
        if let Some(id) = self.copy_debounce.borrow_mut().take() {
            id.remove();
        }
        let expected_gen = self.copy_gen.fetch_add(1, Ordering::AcqRel) + 1;
        arm_auto_copy(
            Rc::clone(&self.canvas),
            self.shell.clone(),
            Rc::clone(&self.copy_debounce),
            Arc::clone(&self.copy_gen),
            expected_gen,
            self.border_style(),
        );
    }

    pub fn prompt_save_dialog(&self) {
        self.canvas.commit_pending_text();
        let stamp = Local::now().format("Screenshot_%Y-%m-%d_%H-%M-%S.png").to_string();
        let save_dir = self.settings.borrow().save_dir.clone();
        let _ = std::fs::create_dir_all(&save_dir);

        let filter_png = gtk::FileFilter::new();
        filter_png.set_name(Some("Pictures (PNG, JPEG)"));
        filter_png.add_mime_type("image/png");
        filter_png.add_mime_type("image/jpeg");
        let filters = gio::ListStore::new::<gtk::FileFilter>();
        filters.append(&filter_png);

        let dialog = gtk::FileDialog::builder()
            .title("Save screenshot")
            .initial_folder(&gio::File::for_path(&save_dir))
            .initial_name(&stamp)
            .filters(&filters)
            .build();

        let canvas = Rc::clone(&self.canvas);
        let border = self.border_style();
        let toast_lbl = self.toast_lbl.clone();
        let toast_rev = self.toast_rev.clone();
        let toast_gen = Rc::clone(&self.toast_gen);
        dialog.save(Some(&self.win), gio::Cancellable::NONE, move |res| {
            if let Ok(file) = res {
                if let Some(path) = file.path() {
                    let doc = canvas.state.borrow().session.doc.clone();
                    match save_document_to_file(&doc, &path, border) {
                        Ok(()) => show_toast_parts(
                            &toast_lbl,
                            &toast_rev,
                            &toast_gen,
                            &format!(
                                "Saved {}",
                                path.file_name()
                                    .and_then(|s| s.to_str())
                                    .unwrap_or("picture")
                            ),
                        ),
                        Err(e) => show_toast_parts(&toast_lbl, &toast_rev, &toast_gen, &e),
                    }
                }
            }
        });
    }

    pub fn toggle_text_actions(self: &Rc<Self>) {
        if self.text_bar.is_visible() {
            self.close_text_actions();
            return;
        }
        self.canvas.commit_pending_text();
        if self.canvas.state.borrow().session.tool == ToolKind::Crop {
            self.cancel_crop();
        }

        self.text_scan_btn.add_css_class("active");
        self.text_bar.set_visible(true);
        self.sync_shapes_bar_visibility();
        self.text_copy_sel_btn.set_visible(false);
        self.text_copy_all_btn.set_visible(false);
        self.text_redact_btn.set_visible(false);
        self.text_install_btn.set_visible(false);

        if !has_tesseract() {
            self.text_status_lbl
                .set_text("Text recognition needs one small package");
            self.text_install_btn.set_visible(true);
            return;
        }

        self.text_status_lbl.set_text("Reading text…");
        let ocr_gen = self.ocr_gen.get().wrapping_add(1);
        self.ocr_gen.set(ocr_gen);
        let doc = self.canvas.state.borrow().session.doc.clone();
        let picture_rev = doc.base_rev();
        let (tx, rx) = std::sync::mpsc::channel::<Result<OcrDocument, String>>();
        std::thread::spawn(move || {
            let _ = tx.send(run_tesseract_on_doc(&doc));
        });
        let ed_weak = Rc::downgrade(self);
        glib::timeout_add_local(std::time::Duration::from_millis(40), move || {
            let result = match rx.try_recv() {
                Ok(r) => r,
                Err(std::sync::mpsc::TryRecvError::Empty) => return glib::ControlFlow::Continue,
                Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                    Err("The text could not be read".to_string())
                }
            };
            if let Some(ed) = ed_weak.upgrade() {
                if ed.ocr_gen.get() != ocr_gen {
                    return glib::ControlFlow::Break;
                }
                // A new snip or a crop arrived while reading: these words belong to the
                // old picture, so drop them instead of drawing them in the wrong places.
                let same_picture =
                    ed.canvas.state.borrow().session.doc.base_rev() == picture_rev;
                if !same_picture {
                    ed.close_text_actions();
                } else if ed.text_bar.is_visible() {
                    match result {
                        Ok(ocr) if !ocr.is_empty() => {
                            ed.canvas.state.borrow_mut().ocr = Some(OcrOverlayState::new(ocr));
                            ed.canvas.queue_draw();
                            ed.sync_status();
                        }
                        Ok(_) => {
                            ed.text_status_lbl.set_text("No text found in this picture");
                        }
                        Err(e) => {
                            ed.text_status_lbl.set_text(&e);
                        }
                    }
                }
            }
            glib::ControlFlow::Break
        });
    }

    pub fn close_text_actions(&self) {
        self.ocr_gen.set(self.ocr_gen.get().wrapping_add(1));
        if !self.text_bar.is_visible() && self.canvas.state.borrow().ocr.is_none() {
            return;
        }
        self.canvas.state.borrow_mut().ocr = None;
        self.text_bar.set_visible(false);
        self.text_scan_btn.remove_css_class("active");
        self.sync_shapes_bar_visibility();
        self.canvas.queue_draw();
    }

    pub fn show_sample_text_actions(&self) {
        let mut ocr = OcrOverlayState::new(sample_ocr_document());
        // Pre-select line 2 ("Highlighted text stays crisp and easy to read.") for preview
        ocr.selected = (4..12).collect();
        self.canvas.state.borrow_mut().ocr = Some(ocr);
        self.text_scan_btn.add_css_class("active");
        self.text_bar.set_visible(true);
        self.sync_shapes_bar_visibility();
        self.sync_status();
        self.canvas.queue_draw();
    }

    fn copy_selected_ocr_text_if_any(&self) -> bool {
        let txt = {
            let s = self.canvas.state.borrow();
            s.ocr
                .as_ref()
                .filter(|o| !o.selected.is_empty())
                .map(|o| o.selected_text())
        };
        if let Some(t) = txt {
            if !t.is_empty() {
                self.shell.copy_text(&t);
                self.show_toast("Copied selected text");
                return true;
            }
        }
        false
    }

    fn copy_selected_ocr_text(&self) {
        if !self.copy_selected_ocr_text_if_any() {
            self.show_toast("Drag across words to select text first");
        }
    }

    fn copy_all_ocr_text(&self) {
        let txt = {
            let s = self.canvas.state.borrow();
            s.ocr.as_ref().map(|o| o.doc.all_text())
        };
        if let Some(t) = txt {
            if !t.is_empty() {
                self.shell.copy_text(&t);
                self.show_toast("Copied all text");
            }
        }
    }

    fn quick_redact_ocr(&self) {
        let count = {
            let mut s = self.canvas.state.borrow_mut();
            let rects = s
                .ocr
                .as_ref()
                .map(|o| o.doc.detect_sensitive_rects())
                .unwrap_or_default();
            let radius = s.session.blur_radius;
            let anns: Vec<Annotation> = rects
                .into_iter()
                .map(|rect| Annotation::Blur { rect, radius })
                .collect();
            let n = anns.len();
            if n > 0 {
                s.session.doc.push_annotations_batch(anns);
            }
            n
        };
        if count > 0 {
            self.canvas.queue_draw();
            self.sync_status();
            self.schedule_auto_copy();
            self.show_toast(&format!(
                "Hid {count} private item{} · Ctrl+Z brings it back",
                if count == 1 { "" } else { "s" }
            ));
        } else {
            self.show_toast("No email addresses or phone numbers found");
        }
    }

    pub fn sync_status(&self) {
        let pct = self.canvas.zoom_percent();
        let (w, h, can_undo, can_redo, ocr_counts) = {
            let s = self.canvas.state.borrow();
            let ocr_c = s.ocr.as_ref().map(|o| {
                (
                    o.doc.words.len(),
                    o.selected.len(),
                    o.doc.detect_sensitive_rects().len(),
                )
            });
            (
                s.session.doc.width(),
                s.session.doc.height(),
                s.session.doc.can_undo(),
                s.session.doc.can_redo(),
                ocr_c,
            )
        };
        self.dim_lbl.set_text(&format!("{w} × {h} px"));
        self.zoom_btn.set_label(&format!("{pct}%"));
        self.undo_btn.set_sensitive(can_undo);
        self.redo_btn.set_sensitive(can_redo);
        if let Some((total, sel, sensitive)) = ocr_counts {
            self.text_install_btn.set_visible(false);
            self.text_copy_all_btn.set_visible(total > 0);
            self.text_copy_sel_btn.set_visible(sel > 0);
            self.text_redact_btn.set_visible(total > 0);
            self.text_redact_btn.set_sensitive(sensitive > 0);
            if sel > 0 {
                self.text_status_lbl.set_text(&format!("{sel} selected"));
            } else {
                self.text_status_lbl.set_text(&format!("{total} words found"));
            }
        }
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

    fn set_pen_color(&self, color: Color) {
        let updated_shape = {
            let mut s = self.canvas.state.borrow_mut();
            s.session.pen_color = color;
            s.session.has_visible_selection()
                && s.session.doc.update_selected_style(Some(color), None, None)
        };
        self.pen_icon.set_accent(Some(color));
        self.shape_icon.set_accent(Some(color));
        self.text_icon.set_accent(Some(color));
        self.sync_shape_dots();
        self.canvas.update_active_text_style();
        if updated_shape {
            self.canvas.queue_draw();
            self.sync_status();
            self.schedule_auto_copy();
        }
    }

    fn set_highlighter_color(&self, color: Color) {
        let updated_shape = {
            let mut s = self.canvas.state.borrow_mut();
            s.session.highlighter_color = color;
            s.session.has_visible_selection()
                && s.session.doc.update_selected_style(Some(color), None, None)
        };
        self.hl_icon.set_accent(Some(color));
        if updated_shape {
            self.canvas.queue_draw();
            self.sync_status();
            self.schedule_auto_copy();
        }
    }
}

fn arm_auto_copy(
    canvas: Rc<EditorCanvas>,
    shell: ShellBridge,
    slot: Rc<RefCell<Option<glib::SourceId>>>,
    copy_gen: Arc<AtomicU64>,
    expected_gen: u64,
    border: Option<BorderStyle>,
) {
    let slot_c = Rc::clone(&slot);
    let gen_ref = Arc::clone(&copy_gen);
    let id = glib::timeout_add_local_once(std::time::Duration::from_millis(450), move || {
        *slot_c.borrow_mut() = None;
        if gen_ref.load(Ordering::Acquire) != expected_gen {
            return;
        }
        let doc = {
            let s = canvas.state.borrow();
            if s.is_drawing() {
                drop(s);
                arm_auto_copy(canvas, shell, slot_c, gen_ref, expected_gen, border);
                return;
            }
            s.session.doc.clone()
        };
        // Encode PNG off the main thread so 4K captures never stall drawing
        std::thread::spawn(move || {
            if gen_ref.load(Ordering::Acquire) != expected_gen {
                return;
            }
            if let Ok(png) = export_document_png_bytes(&doc, border) {
                if gen_ref.load(Ordering::Acquire) != expected_gen {
                    return;
                }
                glib::MainContext::default().invoke(move || {
                    if gen_ref.load(Ordering::Acquire) == expected_gen {
                        shell.copy_png_bytes(&png);
                    }
                });
            }
        });
    });
    *slot.borrow_mut() = Some(id);
}

/// Removes temporary share PNGs older than 10 minutes from runtime storage.
pub fn sweep_stale_share_files() {
    let Ok(entries) = std::fs::read_dir(runtime_dir().join("share")) else {
        return;
    };
    for entry in entries.flatten() {
        let old = entry
            .metadata()
            .and_then(|m| m.modified())
            .ok()
            .and_then(|t| t.elapsed().ok())
            .is_some_and(|age| age > std::time::Duration::from_secs(600));
        if old {
            let _ = std::fs::remove_file(entry.path());
        }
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
    glib::timeout_add_local_once(std::time::Duration::from_millis(2400), move || {
        if gen_c.get() == next {
            rev_c.set_reveal_child(false);
        }
    });
}

fn with_editor(ew: &EditorWeak, f: impl FnOnce(&Rc<EditorWindow>)) {
    let ed = ew.borrow().as_ref().and_then(|w| w.upgrade());
    if let Some(ed) = ed {
        f(&ed);
    }
}

fn capture_mode_icon(mode: CaptureMode) -> Icon {
    match mode {
        CaptureMode::Rectangle => Icon::CaptureRect,
        CaptureMode::Window => Icon::CaptureWindow,
        CaptureMode::Fullscreen => Icon::CaptureFull,
        CaptureMode::Freeform => Icon::CaptureFreeform,
    }
}

struct ToolbarParts<'a> {
    win: &'a gtk::Window,
    canvas: &'a Rc<EditorCanvas>,
    settings: &'a Rc<RefCell<SnipSettings>>,
    tool_marks: &'a Rc<RefCell<Vec<(Vec<ToolKind>, gtk::Widget)>>>,
    pen_shared: &'a InkShared,
    pen_icon: &'a IconView,
    hl_icon: &'a IconView,
    shape_icon: &'a IconView,
    text_icon: &'a IconView,
    redact_icon: &'a IconView,
    area_icon: &'a IconView,
    undo_btn: &'a gtk::Button,
    redo_btn: &'a gtk::Button,
    editor_weak: &'a EditorWeak,
}

struct Toolbar {
    bar: gtk::Widget,
    resp_bar: responsive_bar::ResponsiveBar,
    toolbar_box: gtk::Box,
    strip: gtk::Widget,
    photo_actions: Vec<gtk::Widget>,
    new_btn: gtk::Button,
    new_lbl: gtk::Label,
    photo_kind_btn: gtk::Button,
    video_kind_btn: gtk::Button,
    area_menu: gtk::MenuButton,
    delay_menu: gtk::MenuButton,
    sync_delay: Rc<dyn Fn(u32)>,
    freeform_area_item: gtk::Button,
    kind_seg: gtk::Box,
    copy_btn: gtk::Button,
    copy_lbl: gtk::Label,
    overflow_menu: gtk::MenuButton,
    hl_split: gtk::Widget,
    eraser_split: gtk::Widget,
    sep1: gtk::Widget,
    select_btn: gtk::Widget,
    text_split: gtk::Widget,
    redact_split: gtk::Widget,
    sep2: gtk::Widget,
    crop_btn: gtk::Widget,
    picker_btn: gtk::Widget,
    pen_menu: gtk::MenuButton,
    hl_menu: gtk::MenuButton,
    shapes_menu: gtk::MenuButton,
    redact_menu: gtk::MenuButton,
    eraser_menu: gtk::MenuButton,
    settings_menu: gtk::MenuButton,
    text_scan_btn: gtk::Button,
}

fn separator() -> gtk::Box {
    let sep = gtk::Box::new(gtk::Orientation::Vertical, 0);
    sep.add_css_class("sv-sep");
    sep
}

fn new_popover(padded: bool) -> gtk::Popover {
    let pop = gtk::Popover::new();
    pop.set_has_arrow(false);
    pop.set_position(gtk::PositionType::Bottom);
    pop.set_offset(0, 6);
    pop.add_css_class("sv-pop");
    if padded {
        pop.add_css_class("padded");
    }
    pop
}

fn arrow_menu(tooltip: &str, popover: &gtk::Popover) -> gtk::MenuButton {
    let mb = gtk::MenuButton::new();
    mb.set_child(Some(&icon(Icon::Chevron)));
    mb.add_css_class("sv-btn");
    mb.set_tooltip_text(Some(tooltip));
    mb.set_popover(Some(popover));
    mb
}

/// Windows 11 Snipping Tool layout + smart Snippit upgrades:
/// Left: `+ New`, `📷|🎥`, `Capture Area ▾`, `Delay ▾`.
/// Centre (photo mode): `Pen`, `Highlighter`, `Eraser`, `Shapes` | `Select`, `Text`, `Hide` | `Crop`, `Picker`, `Text actions` | `Undo`, `Redo`.
/// Right: `Save` (floppy disk), `Copy`, `»` overflow (narrow widths), `...` More.
fn build_toolbar(p: ToolbarParts) -> Toolbar {
    let _ = p.win;
    let bar = gtk::Box::new(gtk::Orientation::Horizontal, 4);
    bar.add_css_class("snipv-toolbar");
    let ew = p.editor_weak;

    // ---- Left: New snip + Capture kind (Photo/Video) + Area mode + Timer
    let new_btn = gtk::Button::new();
    let new_box = gtk::Box::new(gtk::Orientation::Horizontal, 7);
    new_box.set_halign(gtk::Align::Center);
    new_box.append(&icon(Icon::Plus));
    let new_lbl = gtk::Label::new(Some("New"));
    new_lbl.set_valign(gtk::Align::Center);
    new_box.append(&new_lbl);
    new_btn.set_child(Some(&new_box));
    new_btn.add_css_class("sv-primary");
    new_btn.set_tooltip_text(Some("Take a new snip (Win+Shift+S or Ctrl+N)"));
    {
        let ew = Rc::clone(ew);
        new_btn.connect_clicked(move |_| {
            with_editor(&ew, |ed| {
                (ed.on_new_snip)(ed.capture_kind.get(), ed.capture_mode.get());
            });
        });
    }

    let kind_seg = gtk::Box::new(gtk::Orientation::Horizontal, 2);
    kind_seg.add_css_class("sv-capture-kind");
    let photo_kind_btn = icon_button(Icon::Camera, "Snip mode (take a screenshot)");
    photo_kind_btn.add_css_class("sv-btn");
    photo_kind_btn.add_css_class("active");
    {
        let ew = Rc::clone(ew);
        photo_kind_btn.connect_clicked(move |_| {
            with_editor(&ew, |ed| ed.set_capture_kind(CaptureKind::Photo));
        });
    }
    let video_kind_btn = icon_button(Icon::Video, "Record mode (record the screen)");
    video_kind_btn.add_css_class("sv-btn");
    {
        let ew = Rc::clone(ew);
        video_kind_btn.connect_clicked(move |_| {
            with_editor(&ew, |ed| ed.set_capture_kind(CaptureKind::Video));
        });
    }
    kind_seg.append(&photo_kind_btn);
    kind_seg.append(&video_kind_btn);

    let (area_menu, freeform_area_item) = build_capture_area_menu(p.area_icon, p.settings, ew);
    let (delay_menu, sync_delay) = build_delay_menu(p.settings);

    let left = gtk::Box::new(gtk::Orientation::Horizontal, 5);
    left.append(&new_btn);
    left.append(&kind_seg);
    left.append(&area_menu);
    left.append(&delay_menu);
    bar.append(&left);

    let left_spacer = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    left_spacer.set_hexpand(true);
    bar.append(&left_spacer);

    // ---- Centre: tools
    let strip = gtk::Box::new(gtk::Orientation::Horizontal, 2);
    strip.add_css_class("sv-group");

    // A tool button. Clicking the tool that is already active opens its options, like Windows.
    let tool_button = |iv: &IconView,
                       tip: &str,
                       pick: Rc<dyn Fn(&EditorWindow) -> ToolKind>,
                       options: Option<gtk::MenuButton>|
     -> gtk::Button {
        let b = gtk::Button::new();
        b.set_child(Some(&iv.widget));
        b.add_css_class("sv-btn");
        b.set_tooltip_text(Some(tip));
        let ew = Rc::clone(ew);
        b.connect_clicked(move |_| {
            with_editor(&ew, |ed| {
                let tool = pick(ed);
                let already = ed.canvas.state.borrow().session.tool == tool;
                if already {
                    if let Some(m) = &options {
                        m.popup();
                    }
                } else {
                    ed.select_tool(tool);
                }
            });
        });
        b
    };
    let fixed = |t: ToolKind| -> Rc<dyn Fn(&EditorWindow) -> ToolKind> { Rc::new(move |_| t) };
    let mark = |tools: &[ToolKind], w: &gtk::Widget| {
        p.tool_marks.borrow_mut().push((tools.to_vec(), w.clone()));
    };
    let split = |main: &gtk::Button, menu: &gtk::MenuButton| -> gtk::Box {
        let b = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        b.add_css_class("sv-split");
        b.append(main);
        b.append(menu);
        b
    };

    // 1. Core Windows ink tools: Pen, Highlighter, Eraser, Shapes
    let pen_shared = p.pen_shared;
    let pen_pop = new_popover(true);
    pen_pop.set_child(Some(&ink_controls(
        InkKind::Pen,
        pen_shared,
        p.canvas,
        p.settings,
        ew,
        &pen_pop,
        Some(ToolKind::Pen),
    )));
    let pen_menu = arrow_menu("Pen colour and thickness", &pen_pop);
    let pen_btn = tool_button(p.pen_icon, "Pen (P)", fixed(ToolKind::Pen), Some(pen_menu.clone()));
    let pen_split = split(&pen_btn, &pen_menu);
    mark(&[ToolKind::Pen], pen_split.upcast_ref());
    strip.append(&pen_split);

    // Highlighter
    let hl_shared = InkShared::new(InkKind::Highlighter, p.canvas, p.settings);
    let hl_pop = new_popover(true);
    let hl_box = ink_controls(
        InkKind::Highlighter,
        &hl_shared,
        p.canvas,
        p.settings,
        ew,
        &hl_pop,
        Some(ToolKind::Highlighter),
    );
    let straight_row = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    straight_row.set_margin_top(2);
    let straight_lbl = gtk::Label::new(Some("Straight lines"));
    straight_lbl.add_css_class("sv-pref-title");
    straight_lbl.set_halign(gtk::Align::Start);
    straight_lbl.set_hexpand(true);
    let straight_sw = gtk::Switch::new();
    straight_sw.set_active(p.canvas.state.borrow().session.highlighter_straight);
    straight_sw.set_valign(gtk::Align::Center);
    {
        let c_ref = Rc::clone(p.canvas);
        let s_ref = Rc::clone(p.settings);
        let ew_c = Rc::clone(ew);
        straight_sw.connect_state_set(move |_, active| {
            c_ref.state.borrow_mut().session.highlighter_straight = active;
            {
                let mut s = s_ref.borrow_mut();
                s.highlighter_straight = active;
                let _ = s.save();
            }
            with_editor(&ew_c, |ed| ed.refresh_highlighter_hint());
            glib::Propagation::Proceed
        });
    }
    straight_row.append(&straight_lbl);
    straight_row.append(&straight_sw);
    hl_box.append(&straight_row);
    hl_pop.set_child(Some(&hl_box));
    let hl_menu = arrow_menu("Highlighter colour and thickness", &hl_pop);
    let hl_btn = tool_button(
        p.hl_icon,
        "Highlighter (H)",
        fixed(ToolKind::Highlighter),
        Some(hl_menu.clone()),
    );
    let hl_split = split(&hl_btn, &hl_menu);
    mark(&[ToolKind::Highlighter], hl_split.upcast_ref());
    strip.append(&hl_split);

    // Eraser
    let eraser_menu = arrow_menu("Eraser options", &build_eraser_popover(p.canvas, ew));
    let eraser_btn = tool_button(
        &IconView::new(Icon::Eraser),
        "Eraser (E)",
        fixed(ToolKind::Eraser),
        Some(eraser_menu.clone()),
    );
    let eraser_split = split(&eraser_btn, &eraser_menu);
    mark(&[ToolKind::Eraser], eraser_split.upcast_ref());
    strip.append(&eraser_split);

    // Shapes (clicking toggles the floating Shapes sub-toolbar or activates last shape)
    let shapes_pop = new_popover(false);
    let shape_ink = ink_controls(
        InkKind::Pen,
        pen_shared,
        p.canvas,
        p.settings,
        ew,
        &shapes_pop,
        None,
    );
    shape_ink.append(&fill_controls(p.canvas, p.settings, ew, &shapes_pop));
    build_tool_menu(
        &shapes_pop,
        &[
            (ToolKind::Arrow, "Arrow", "A"),
            (ToolKind::Line, "Line", "L"),
            (ToolKind::Rectangle, "Rectangle", "R"),
            (ToolKind::Ellipse, "Oval", "O"),
            (ToolKind::StepNumber, "Numbered step", "N"),
        ],
        p.tool_marks,
        ew,
        Some(&shape_ink),
    );
    let shapes_menu = arrow_menu("Choose a shape, colour and thickness", &shapes_pop);
    let shapes_btn = gtk::Button::new();
    shapes_btn.set_child(Some(&p.shape_icon.widget));
    shapes_btn.add_css_class("sv-btn");
    shapes_btn.set_tooltip_text(Some("Shapes: arrow, line, box, oval, numbered steps"));
    {
        let ew = Rc::clone(ew);
        shapes_btn.connect_clicked(move |_| {
            with_editor(&ew, |ed| ed.toggle_shapes_from_button());
        });
    }
    let shapes_split = split(&shapes_btn, &shapes_menu);
    mark(&SHAPE_TOOLS, shapes_split.upcast_ref());
    strip.append(&shapes_split);

    let sep1 = separator();
    strip.append(&sep1);

    // 2. Smart Snippit tools: Select, Text layers, Blur/Pixelate
    let select_btn = tool_button(
        &IconView::new(Icon::Cursor),
        "Select and move things you added (V)",
        fixed(ToolKind::Select),
        None,
    );
    mark(&[ToolKind::Select], select_btn.upcast_ref());
    strip.append(&select_btn);

    let text_pop = new_popover(true);
    text_pop.set_child(Some(&text_controls(
        pen_shared,
        p.canvas,
        p.settings,
        ew,
        &text_pop,
    )));
    {
        let c_ref = Rc::clone(p.canvas);
        text_pop.connect_closed(move |_| c_ref.refocus_active_text());
    }
    let text_menu = arrow_menu("Text colour, size and style", &text_pop);
    let text_btn = tool_button(
        p.text_icon,
        "Text (T)",
        fixed(ToolKind::Text),
        Some(text_menu.clone()),
    );
    let text_split = split(&text_btn, &text_menu);
    mark(&[ToolKind::Text], text_split.upcast_ref());
    strip.append(&text_split);

    let redact_pop = new_popover(false);
    build_tool_menu(
        &redact_pop,
        &[
            (ToolKind::Blur, "Blur", "B"),
            (ToolKind::Pixelate, "Pixelate", "X"),
        ],
        p.tool_marks,
        ew,
        None,
    );
    let redact_menu = arrow_menu("Choose how to hide things", &redact_pop);
    let redact_btn = tool_button(
        p.redact_icon,
        "Hide private details (blur or pixelate)",
        Rc::new(|ed: &EditorWindow| ed.last_redact()),
        Some(redact_menu.clone()),
    );
    let redact_split = split(&redact_btn, &redact_menu);
    mark(&REDACT_TOOLS, redact_split.upcast_ref());
    strip.append(&redact_split);

    let sep2 = separator();
    strip.append(&sep2);

    // 3. Utilities: Crop, Colour Picker, Text Actions (OCR)
    let crop_btn = tool_button(
        &IconView::new(Icon::Crop),
        "Crop (C or Ctrl+R)",
        fixed(ToolKind::Crop),
        None,
    );
    mark(&[ToolKind::Crop], crop_btn.upcast_ref());
    strip.append(&crop_btn);

    let picker_btn = tool_button(
        &IconView::new(Icon::Picker),
        "Pick a colour from the picture (I)",
        fixed(ToolKind::ColorPicker),
        None,
    );
    mark(&[ToolKind::ColorPicker], picker_btn.upcast_ref());
    strip.append(&picker_btn);

    let text_scan_btn = icon_button(
        Icon::TextScan,
        "Text actions — copy or hide text in the picture",
    );
    text_scan_btn.add_css_class("sv-btn");
    {
        let ew = Rc::clone(ew);
        text_scan_btn.connect_clicked(move |_| with_editor(&ew, |ed| ed.toggle_text_actions()));
    }
    strip.append(&text_scan_btn);

    let sep3 = separator();
    strip.append(&sep3);
    strip.append(p.undo_btn);
    strip.append(p.redo_btn);
    bar.append(&strip);

    let right_spacer = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    right_spacer.set_hexpand(true);
    bar.append(&right_spacer);

    // ---- Right: Save (floppy disk), Copy, Overflow (»), More (...)
    let right = gtk::Box::new(gtk::Orientation::Horizontal, 4);

    let save_btn = icon_button(Icon::Save, "Save as a file (Ctrl+S)");
    save_btn.add_css_class("sv-btn");
    {
        let ew = Rc::clone(ew);
        save_btn.connect_clicked(move |_| with_editor(&ew, |ed| ed.prompt_save_dialog()));
    }
    right.append(&save_btn);

    let copy_btn = gtk::Button::new();
    let copy_box = gtk::Box::new(gtk::Orientation::Horizontal, 7);
    copy_box.set_halign(gtk::Align::Center);
    copy_box.append(&icon(Icon::Copy));
    let copy_lbl = gtk::Label::new(Some("Copy"));
    copy_lbl.set_valign(gtk::Align::Center);
    copy_box.append(&copy_lbl);
    copy_btn.set_child(Some(&copy_box));
    copy_btn.add_css_class("sv-secondary");
    copy_btn.set_tooltip_text(Some("Copy the picture (Ctrl+C)"));
    {
        let ew = Rc::clone(ew);
        copy_btn.connect_clicked(move |_| with_editor(&ew, |ed| ed.copy_to_clipboard()));
    }
    right.append(&copy_btn);

    let overflow_pop = new_popover(false);
    let overflow_box = gtk::Box::new(gtk::Orientation::Vertical, 2);
    overflow_pop.set_child(Some(&overflow_box));
    {
        let ew = Rc::clone(ew);
        let ob = overflow_box.clone();
        let op = overflow_pop.clone();
        overflow_pop.connect_map(move |_| {
            with_editor(&ew, |ed| ed.populate_overflow_menu(&ob, &op));
        });
    }
    let overflow_menu = gtk::MenuButton::new();
    overflow_menu.set_child(Some(&icon(Icon::Overflow)));
    overflow_menu.add_css_class("sv-btn");
    overflow_menu.set_tooltip_text(Some("More tools"));
    overflow_menu.set_popover(Some(&overflow_pop));
    overflow_menu.set_visible(false);
    right.append(&overflow_menu);

    let settings_menu = gtk::MenuButton::new();
    settings_menu.set_child(Some(&icon(Icon::More)));
    settings_menu.add_css_class("sv-btn");
    settings_menu.set_tooltip_text(Some("Settings and shortcuts"));
    settings_menu.set_popover(Some(&build_settings_popover(p.settings, ew)));
    right.append(&settings_menu);
    bar.append(&right);

    let resp_bar = responsive_bar::ResponsiveBar::new(&bar);

    Toolbar {
        bar: resp_bar.clone().upcast(),
        resp_bar,
        toolbar_box: bar,
        strip: strip.upcast(),
        photo_actions: vec![save_btn.upcast(), copy_btn.clone().upcast()],
        new_btn,
        new_lbl,
        photo_kind_btn,
        video_kind_btn,
        area_menu,
        delay_menu,
        sync_delay,
        freeform_area_item,
        kind_seg,
        copy_btn,
        copy_lbl,
        overflow_menu,
        hl_split: hl_split.upcast(),
        eraser_split: eraser_split.upcast(),
        sep1: sep1.upcast(),
        select_btn: select_btn.upcast(),
        text_split: text_split.upcast(),
        redact_split: redact_split.upcast(),
        sep2: sep2.upcast(),
        crop_btn: crop_btn.upcast(),
        picker_btn: picker_btn.upcast(),
        pen_menu,
        hl_menu,
        shapes_menu,
        redact_menu,
        eraser_menu,
        settings_menu,
        text_scan_btn,
    }
}

/// Floating Windows 11-style Shapes sub-toolbar shown below the main toolbar when Shapes is active.
fn build_shapes_subbar(
    canvas: &Rc<EditorCanvas>,
    settings: &Rc<RefCell<SnipSettings>>,
    pen_shared: &InkShared,
    tool_marks: &Rc<RefCell<Vec<(Vec<ToolKind>, gtk::Widget)>>>,
    editor_weak: &EditorWeak,
) -> (gtk::Box, gtk::Box, gtk::Box, gtk::MenuButton) {
    let pill = gtk::Box::new(gtk::Orientation::Horizontal, 3);
    pill.add_css_class("shapes-subbar");
    pill.set_halign(gtk::Align::Center);
    pill.set_valign(gtk::Align::Start);
    pill.set_visible(false);

    // Arrow gets a split button [ ↗ | ▾ ] with a size dropdown menu matching the main toolbar.
    let arrow_pop = new_popover(false);
    arrow_pop.set_child(Some(&arrow_size_controls(
        canvas,
        settings,
        editor_weak,
        &arrow_pop,
    )));
    let arrow_menu_btn = arrow_menu("Arrow size", &arrow_pop);
    arrow_menu_btn.add_css_class("small");
    let arrow_btn = icon_button(Icon::Arrow, "Arrow (A)");
    arrow_btn.add_css_class("sv-btn");
    arrow_btn.add_css_class("small");
    {
        let ew = Rc::clone(editor_weak);
        let am = arrow_menu_btn.clone();
        arrow_btn.connect_clicked(move |_| {
            with_editor(&ew, |ed| {
                let is_arrow = ed.canvas.state.borrow().session.tool == ToolKind::Arrow;
                if is_arrow {
                    am.popup();
                } else {
                    ed.select_tool(ToolKind::Arrow);
                }
            });
        });
    }
    let arrow_split = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    arrow_split.add_css_class("sv-split");
    arrow_split.add_css_class("small");
    arrow_split.append(&arrow_btn);
    arrow_split.append(&arrow_menu_btn);
    tool_marks
        .borrow_mut()
        .push((vec![ToolKind::Arrow], arrow_split.clone().upcast()));
    pill.append(&arrow_split);

    for (tk, ic, tip) in [
        (ToolKind::Line, Icon::Line, "Line (L)"),
        (ToolKind::Rectangle, Icon::Rect, "Rectangle (R)"),
        (ToolKind::Ellipse, Icon::Ellipse, "Oval (O)"),
        (ToolKind::StepNumber, Icon::Step, "Numbered step (N)"),
    ] {
        let b = icon_button(ic, tip);
        b.add_css_class("sv-btn");
        b.add_css_class("small");
        let ew = Rc::clone(editor_weak);
        b.connect_clicked(move |_| with_editor(&ew, |ed| ed.select_tool(tk)));
        tool_marks.borrow_mut().push((vec![tk], b.clone().upcast()));
        pill.append(&b);
    }

    pill.append(&separator());

    let outline_dot = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    outline_dot.add_css_class("color-dot");
    outline_dot.set_valign(gtk::Align::Center);
    let outline_pop = new_popover(true);
    outline_pop.set_child(Some(&ink_controls(
        InkKind::Pen,
        pen_shared,
        canvas,
        settings,
        editor_weak,
        &outline_pop,
        None,
    )));
    let outline_mb = gtk::MenuButton::new();
    outline_mb.add_css_class("sv-btn");
    outline_mb.add_css_class("small");
    outline_mb.set_tooltip_text(Some("Outline colour and thickness"));
    let outline_face = gtk::Box::new(gtk::Orientation::Horizontal, 6);
    outline_face.set_margin_start(6);
    outline_face.set_margin_end(4);
    outline_face.append(&outline_dot);
    let outline_lbl = gtk::Label::new(Some("Outline"));
    outline_face.append(&outline_lbl);
    outline_face.append(&icon(Icon::Chevron));
    outline_mb.set_child(Some(&outline_face));
    outline_mb.set_popover(Some(&outline_pop));
    pill.append(&outline_mb);

    let fill_dot = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    fill_dot.add_css_class("color-dot");
    fill_dot.set_valign(gtk::Align::Center);
    let fill_pop = new_popover(true);
    fill_pop.set_child(Some(&fill_controls(canvas, settings, editor_weak, &fill_pop)));
    let fill_mb = gtk::MenuButton::new();
    fill_mb.add_css_class("sv-btn");
    fill_mb.add_css_class("small");
    fill_mb.set_tooltip_text(Some("Shape fill colour"));
    let fill_face = gtk::Box::new(gtk::Orientation::Horizontal, 6);
    fill_face.set_margin_start(6);
    fill_face.set_margin_end(4);
    fill_face.append(&fill_dot);
    let fill_lbl = gtk::Label::new(Some("Fill"));
    fill_face.append(&fill_lbl);
    fill_face.append(&icon(Icon::Chevron));
    fill_mb.set_child(Some(&fill_face));
    fill_mb.set_popover(Some(&fill_pop));
    pill.append(&fill_mb);

    (pill, outline_dot, fill_dot, arrow_menu_btn)
}

fn active_arrow_width_for_ui(cs: &CanvasState) -> f64 {
    let raw = if cs.session.has_visible_selection() {
        match cs
            .session
            .doc
            .selected
            .and_then(|i| cs.session.doc.annotations.get(i))
        {
            Some(Annotation::Arrow { width, .. }) => *width,
            _ => cs.session.arrow_width,
        }
    } else {
        cs.session.arrow_width
    };
    if raw.is_finite() {
        snipv_core::clamp_safe(raw, MIN_ARROW_WIDTH, MAX_ARROW_WIDTH)
    } else {
        DEFAULT_ARROW_WIDTH
    }
}

fn apply_arrow_width(cs: &mut CanvasState, width: f64) -> bool {
    cs.session.arrow_width = width;
    if cs.session.has_visible_selection()
        && matches!(
            cs.session
                .doc
                .selected
                .and_then(|i| cs.session.doc.annotations.get(i)),
            Some(Annotation::Arrow { .. })
        )
    {
        cs.session.doc.update_selected_style(None, Some(width), None)
    } else {
        false
    }
}

fn sync_arrow_preset_buttons(presets: &Rc<RefCell<Vec<(f64, gtk::Button)>>>, width: f64) {
    for (preset_w, btn) in presets.borrow().iter() {
        if (*preset_w - width).abs() < 0.5 {
            btn.add_css_class("active");
        } else {
            btn.remove_css_class("active");
        }
    }
}

fn arrow_size_controls(
    canvas: &Rc<EditorCanvas>,
    settings: &Rc<RefCell<SnipSettings>>,
    editor_weak: &EditorWeak,
    pop: &gtk::Popover,
) -> gtk::Box {
    let vbox = gtk::Box::new(gtk::Orientation::Vertical, 2);

    let title = eyebrow("Arrow size");
    title.set_margin_start(9);
    title.set_margin_end(9);
    title.set_margin_top(4);
    title.set_margin_bottom(2);
    vbox.append(&title);

    let initial_w = active_arrow_width_for_ui(&canvas.state.borrow());
    let presets: Rc<RefCell<Vec<(f64, gtk::Button)>>> = Rc::default();
    let syncing = Rc::new(Cell::new(false));
    let size_adj = gtk::Adjustment::new(initial_w, MIN_ARROW_WIDTH, MAX_ARROW_WIDTH, 1.0, 2.0, 0.0);
    let size_val = gtk::Label::new(Some(&format!("{} px", initial_w.round() as i32)));
    size_val.add_css_class("pref-value");

    for &(label, w) in ARROW_SIZE_PRESETS {
        let btn = gtk::Button::new();
        btn.add_css_class("sv-menu-item");
        let row = gtk::Box::new(gtk::Orientation::Horizontal, 10);
        row.append(&arrow_size_preview(w));
        let lbl = gtk::Label::new(Some(label));
        lbl.set_halign(gtk::Align::Start);
        lbl.set_hexpand(true);
        row.append(&lbl);
        let px_lbl = gtk::Label::new(Some(&format!("{} px", w.round() as i32)));
        px_lbl.add_css_class("pref-value");
        px_lbl.set_margin_start(14);
        row.append(&px_lbl);
        btn.set_child(Some(&row));

        if (w - initial_w).abs() < 0.5 {
            btn.add_css_class("active");
        }

        let c_ref = Rc::clone(canvas);
        let s_ref = Rc::clone(settings);
        let ew = Rc::clone(editor_weak);
        let p_ref = pop.clone();
        let presets_c = Rc::clone(&presets);
        let adj_c = size_adj.clone();
        let sv_c = size_val.clone();
        let syn_c = Rc::clone(&syncing);
        btn.connect_clicked(move |_| {
            let modified = apply_arrow_width(&mut c_ref.state.borrow_mut(), w);
            {
                let mut s = s_ref.borrow_mut();
                s.arrow_width = w;
                let _ = s.save();
            }
            syn_c.set(true);
            adj_c.set_value(w);
            sv_c.set_text(&format!("{} px", w.round() as i32));
            sync_arrow_preset_buttons(&presets_c, w);
            syn_c.set(false);

            c_ref.queue_draw();
            p_ref.popdown();
            with_editor(&ew, |ed| {
                let is_arrow = ed.canvas.state.borrow().session.tool == ToolKind::Arrow;
                if !is_arrow {
                    ed.select_tool(ToolKind::Arrow);
                }
                if modified {
                    ed.sync_status();
                    ed.schedule_auto_copy();
                }
            });
        });

        presets.borrow_mut().push((w, btn.clone()));
        vbox.append(&btn);
    }

    let rule = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    rule.add_css_class("sv-rule");
    vbox.append(&rule);

    let footer = gtk::Box::new(gtk::Orientation::Vertical, 6);
    footer.set_margin_top(4);
    footer.set_margin_bottom(6);
    footer.set_margin_start(9);
    footer.set_margin_end(9);

    let size_head = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    let size_lbl = eyebrow("Size");
    size_lbl.set_hexpand(true);
    size_head.append(&size_lbl);
    size_head.append(&size_val);
    footer.append(&size_head);

    let scale = gtk::Scale::new(gtk::Orientation::Horizontal, Some(&size_adj));
    scale.set_draw_value(false);
    scale.set_size_request(210, -1);
    {
        let c_ref = Rc::clone(canvas);
        let s_ref = Rc::clone(settings);
        let ew = Rc::clone(editor_weak);
        let presets_c = Rc::clone(&presets);
        let sv_c = size_val.clone();
        let syn_c = Rc::clone(&syncing);
        size_adj.connect_value_changed(move |adj| {
            let v = snipv_core::clamp_safe(adj.value().round(), MIN_ARROW_WIDTH, MAX_ARROW_WIDTH);
            sv_c.set_text(&format!("{} px", v as i32));
            sync_arrow_preset_buttons(&presets_c, v);
            if syn_c.get() {
                return;
            }
            let modified = apply_arrow_width(&mut c_ref.state.borrow_mut(), v);
            {
                let mut s = s_ref.borrow_mut();
                s.arrow_width = v;
                let _ = s.save();
            }
            c_ref.queue_draw();
            if modified {
                with_editor(&ew, |ed| {
                    ed.sync_status();
                    ed.schedule_auto_copy();
                });
            }
        });
    }
    footer.append(&scale);
    vbox.append(&footer);

    {
        let c_ref = Rc::clone(canvas);
        let presets_c = Rc::clone(&presets);
        let adj_c = size_adj;
        let sv_c = size_val;
        let syn_c = syncing;
        pop.connect_map(move |_| {
            let w = active_arrow_width_for_ui(&c_ref.state.borrow());
            syn_c.set(true);
            adj_c.set_value(w);
            sv_c.set_text(&format!("{} px", w.round() as i32));
            sync_arrow_preset_buttons(&presets_c, w);
            syn_c.set(false);
        });
    }

    vbox
}

fn build_capture_area_menu(
    area_icon: &IconView,
    settings: &Rc<RefCell<SnipSettings>>,
    ew: &EditorWeak,
) -> (gtk::MenuButton, gtk::Button) {
    let mb = gtk::MenuButton::new();
    mb.add_css_class("sv-btn");
    mb.add_css_class("delay");
    mb.set_tooltip_text(Some("Snipping mode (Rectangle, Window, Full screen, Freeform)"));

    let face = gtk::Box::new(gtk::Orientation::Horizontal, 4);
    face.append(&area_icon.widget);
    face.append(&icon(Icon::Chevron));
    mb.set_child(Some(&face));

    let pop = new_popover(false);
    let vbox = gtk::Box::new(gtk::Orientation::Vertical, 2);
    let items: Rc<RefCell<Vec<(CaptureMode, gtk::Button)>>> = Rc::default();
    let cur = settings.borrow().last_capture_mode;
    let mut freeform_btn: Option<gtk::Button> = None;

    for (mode, ic, label) in [
        (CaptureMode::Rectangle, Icon::CaptureRect, "Rectangle"),
        (CaptureMode::Window, Icon::CaptureWindow, "Window"),
        (CaptureMode::Fullscreen, Icon::CaptureFull, "Full screen"),
        (CaptureMode::Freeform, Icon::CaptureFreeform, "Freeform"),
    ] {
        let btn = menu_item(ic, label, None);
        if cur == mode {
            btn.add_css_class("active");
        }
        let ew_c = Rc::clone(ew);
        let p_ref = pop.clone();
        let all = Rc::clone(&items);
        btn.connect_clicked(move |_| {
            for (m, b) in all.borrow().iter() {
                if *m == mode {
                    b.add_css_class("active");
                } else {
                    b.remove_css_class("active");
                }
            }
            with_editor(&ew_c, |ed| ed.set_capture_mode(mode));
            p_ref.popdown();
        });
        vbox.append(&btn);
        if mode == CaptureMode::Freeform {
            freeform_btn = Some(btn.clone());
        }
        items.borrow_mut().push((mode, btn));
    }
    pop.set_child(Some(&vbox));
    mb.set_popover(Some(&pop));
    (mb, freeform_btn.expect("freeform menu item"))
}

impl EditorWindow {
    fn populate_overflow_menu(self: &Rc<Self>, vbox: &gtk::Box, pop: &gtk::Popover) {
        while let Some(child) = vbox.first_child() {
            vbox.remove(&child);
        }
        let step = self.step_now.get();
        let active_tool = self.canvas.state.borrow().session.tool;
        let ocr_on = self.text_bar.is_visible();

        let add_tool = |ic: Icon, label: &str, key: &str, tk: ToolKind, active: bool| {
            let b = menu_item(ic, label, Some(key));
            if active {
                b.add_css_class("active");
            }
            let me = Rc::clone(self);
            let p = pop.clone();
            b.connect_clicked(move |_| {
                p.popdown();
                me.select_tool(tk);
            });
            vbox.append(&b);
        };

        let mut added_tools = false;
        if step.hides_text() {
            add_tool(
                Icon::Text,
                "Text",
                "T",
                ToolKind::Text,
                active_tool == ToolKind::Text,
            );
            added_tools = true;
        }
        if step.hides_redact() {
            let redact_tool = self.last_redact();
            let redact_label = if redact_tool == ToolKind::Pixelate {
                "Pixelate"
            } else {
                "Blur"
            };
            add_tool(
                tool_icon(redact_tool),
                redact_label,
                if redact_tool == ToolKind::Pixelate { "X" } else { "B" },
                redact_tool,
                REDACT_TOOLS.contains(&active_tool),
            );
            added_tools = true;
        }
        if step.hides_crop() {
            add_tool(
                Icon::Crop,
                "Crop",
                "C",
                ToolKind::Crop,
                active_tool == ToolKind::Crop,
            );
            added_tools = true;
        }
        if step.hides_highlighter() {
            add_tool(
                Icon::Highlighter,
                "Highlighter",
                "H",
                ToolKind::Highlighter,
                active_tool == ToolKind::Highlighter,
            );
            added_tools = true;
        }
        if step.hides_eraser() {
            add_tool(
                Icon::Eraser,
                "Eraser",
                "E",
                ToolKind::Eraser,
                active_tool == ToolKind::Eraser,
            );
            added_tools = true;
        }
        if step.hides_select() {
            add_tool(
                Icon::Cursor,
                "Select & move",
                "V",
                ToolKind::Select,
                active_tool == ToolKind::Select,
            );
            added_tools = true;
        }
        if step.hides_ocr() {
            let ocr_btn = menu_item(Icon::TextScan, "Text actions", None);
            if ocr_on {
                ocr_btn.add_css_class("active");
            }
            {
                let me = Rc::clone(self);
                let p = pop.clone();
                ocr_btn.connect_clicked(move |_| {
                    p.popdown();
                    me.toggle_text_actions();
                });
            }
            vbox.append(&ocr_btn);
            added_tools = true;
        }
        if step.hides_picker() {
            add_tool(
                Icon::Picker,
                "Pick a colour",
                "I",
                ToolKind::ColorPicker,
                active_tool == ToolKind::ColorPicker,
            );
            added_tools = true;
        }

        if added_tools && step.hides_delay() {
            let rule = gtk::Box::new(gtk::Orientation::Horizontal, 0);
            rule.add_css_class("sv-rule");
            vbox.append(&rule);
        }

        if step.hides_kind() {
            let is_video = self.capture_kind.get() == CaptureKind::Video;
            let kind_btn = menu_item(
                if is_video { Icon::Camera } else { Icon::Video },
                if is_video {
                    "Switch to Snip mode"
                } else {
                    "Switch to Record mode"
                },
                None,
            );
            {
                let me = Rc::clone(self);
                let p = pop.clone();
                kind_btn.connect_clicked(move |_| {
                    p.popdown();
                    let next = if me.capture_kind.get() == CaptureKind::Video {
                        CaptureKind::Photo
                    } else {
                        CaptureKind::Video
                    };
                    me.set_capture_kind(next);
                });
            }
            vbox.append(&kind_btn);
        }

        if step.hides_area() {
            let cur_mode = self.capture_mode.get();
            let area_btn = menu_item(
                capture_mode_icon(cur_mode),
                &format!("Capture area: {}", cur_mode.label()),
                None,
            );
            {
                let me = Rc::clone(self);
                let p = pop.clone();
                area_btn.connect_clicked(move |_| {
                    p.popdown();
                    let next = match me.capture_mode.get() {
                        CaptureMode::Rectangle => CaptureMode::Window,
                        CaptureMode::Window => CaptureMode::Fullscreen,
                        CaptureMode::Fullscreen => {
                            if me.capture_kind.get() == CaptureKind::Video {
                                CaptureMode::Rectangle
                            } else {
                                CaptureMode::Freeform
                            }
                        }
                        CaptureMode::Freeform => CaptureMode::Rectangle,
                    };
                    me.set_capture_mode(next);
                });
            }
            vbox.append(&area_btn);
        }

        if step.hides_delay() {
            let secs = self.settings.borrow().delay_secs;
            let delay_btn = menu_item(Icon::Timer, &format!("Delay: {}", delay_text(secs)), None);
            {
                let me = Rc::clone(self);
                let p = pop.clone();
                delay_btn.connect_clicked(move |_| {
                    p.popdown();
                    let next = match me.settings.borrow().delay_secs {
                        0 => 3,
                        3 => 5,
                        5 => 10,
                        _ => 0,
                    };
                    {
                        let mut s = me.settings.borrow_mut();
                        s.delay_secs = next;
                        let _ = s.save();
                    }
                    (me.sync_delay)(next);
                });
            }
            vbox.append(&delay_btn);
        }
    }
}

fn has_tesseract() -> bool {
    std::process::Command::new("tesseract")
        .arg("--version")
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .is_ok_and(|s| s.success())
}

fn run_tesseract_on_doc(doc: &SnipDocument) -> Result<OcrDocument, String> {
    let png = export_document_png_bytes(doc, None)?;
    let dir = runtime_dir().join("ocr");
    let _ = std::fs::create_dir_all(&dir);
    let tmp = dir.join(format!("ocr-{}.png", glib::monotonic_time()));
    std::fs::write(&tmp, png).map_err(|e| format!("Could not write temporary image: {e}"))?;

    let out = std::process::Command::new("tesseract")
        .arg(&tmp)
        .arg("stdout")
        .args(["-l", "nor+eng", "--psm", "3", "tsv"])
        .output();
    let out = match out {
        Ok(o) if o.status.success() => Ok(o),
        _ => std::process::Command::new("tesseract")
            .arg(&tmp)
            .arg("stdout")
            .args(["-l", "eng", "--psm", "3", "tsv"])
            .output()
            .map_err(|e| format!("Could not run text recognition: {e}")),
    };
    let _ = std::fs::remove_file(&tmp);
    let out = out?;
    if !out.status.success() {
        return Err("Text recognition failed".to_string());
    }
    let tsv = String::from_utf8_lossy(&out.stdout);
    Ok(parse_tesseract_tsv(&tsv))
}

fn delay_text(secs: u32) -> String {
    if secs == 0 {
        "No delay".to_string()
    } else {
        format!("{secs} seconds")
    }
}

/// Delay before the next snip taken with the New button, like the timer in Windows
/// Snipping Tool (gives you time to open a menu first). The hotkey is always instant.
fn build_delay_menu(settings: &Rc<RefCell<SnipSettings>>) -> (gtk::MenuButton, Rc<dyn Fn(u32)>) {
    let mb = gtk::MenuButton::new();
    mb.add_css_class("sv-btn");
    mb.add_css_class("delay");
    mb.set_tooltip_text(Some("Wait a few seconds before the snip (time to open a menu)"));

    let face = gtk::Box::new(gtk::Orientation::Horizontal, 4);
    face.append(&icon(Icon::Timer));
    let face_lbl = gtk::Label::new(None);
    face.append(&face_lbl);
    face.append(&icon(Icon::Chevron));
    mb.set_child(Some(&face));
    let show = {
        let face_lbl = face_lbl.clone();
        move |secs: u32| {
            face_lbl.set_visible(secs > 0);
            face_lbl.set_text(&format!("{secs}s"));
        }
    };
    show(settings.borrow().delay_secs);

    let pop = new_popover(false);
    let vbox = gtk::Box::new(gtk::Orientation::Vertical, 2);
    let items: Rc<RefCell<Vec<(u32, gtk::Button)>>> = Rc::default();
    let sync_items = Rc::clone(&items);
    let sync_show = show.clone();
    let sync_delay: Rc<dyn Fn(u32)> = Rc::new(move |secs: u32| {
        for (v, b) in sync_items.borrow().iter() {
            if *v == secs {
                b.add_css_class("active");
            } else {
                b.remove_css_class("active");
            }
        }
        sync_show(secs);
    });
    for secs in [0u32, 3, 5, 10] {
        let btn = menu_item(Icon::Timer, &delay_text(secs), None);
        if settings.borrow().delay_secs == secs {
            btn.add_css_class("active");
        }
        let s_ref = Rc::clone(settings);
        let p_ref = pop.clone();
        let sync = Rc::clone(&sync_delay);
        btn.connect_clicked(move |_| {
            {
                let mut s = s_ref.borrow_mut();
                s.delay_secs = secs;
                let _ = s.save();
            }
            sync(secs);
            p_ref.popdown();
        });
        vbox.append(&btn);
        items.borrow_mut().push((secs, btn));
    }
    pop.set_child(Some(&vbox));
    mb.set_popover(Some(&pop));
    (mb, sync_delay)
}

#[derive(Clone, Copy, PartialEq)]
enum InkKind {
    Pen,
    Highlighter,
}

fn eyebrow(text: &str) -> gtk::Label {
    let l = gtk::Label::new(Some(text));
    l.add_css_class("pref-eyebrow");
    l.set_halign(gtk::Align::Start);
    l
}

/// Colour + size controls shared by every place that edits the same ink (the pen's colour
/// and thickness are also used by shapes and text, so the Pen and Shapes menus stay in sync).
#[derive(Clone)]
struct InkShared {
    swatches: Rc<RefCell<Vec<(String, gtk::Button)>>>,
    size: gtk::Adjustment,
}

impl InkShared {
    fn new(kind: InkKind, canvas: &Rc<EditorCanvas>, settings: &Rc<RefCell<SnipSettings>>) -> Self {
        let (value, lo, hi, step) = {
            let s = canvas.state.borrow();
            match kind {
                InkKind::Pen => (s.session.pen_width, 2.0, 20.0, 1.0),
                InkKind::Highlighter => (s.session.highlighter_width, 10.0, 48.0, 2.0),
            }
        };
        let size = gtk::Adjustment::new(value.clamp(lo, hi), lo, hi, step, step * 2.0, 0.0);
        let c_ref = Rc::clone(canvas);
        let s_ref = Rc::clone(settings);
        size.connect_value_changed(move |adj| {
            let v = adj.value();
            {
                let mut cs = c_ref.state.borrow_mut();
                match kind {
                    InkKind::Pen => {
                        cs.session.pen_width = v;
                        if cs.session.has_visible_selection() {
                            cs.session.doc.update_selected_style(None, Some(v), None);
                        }
                    }
                    InkKind::Highlighter => {
                        cs.session.highlighter_width = v;
                        if cs.session.has_visible_selection() {
                            cs.session.doc.update_selected_style(None, Some(v), None);
                        }
                    }
                }
            }
            {
                let mut s = s_ref.borrow_mut();
                match kind {
                    InkKind::Pen => s.pen_width = v,
                    InkKind::Highlighter => s.highlighter_width = v,
                }
                let _ = s.save();
            }
            c_ref.queue_draw();
        });
        Self {
            swatches: Rc::default(),
            size,
        }
    }
}

/// Builds the "Colour" swatch row and "Size" slider.
fn ink_controls(
    kind: InkKind,
    shared: &InkShared,
    canvas: &Rc<EditorCanvas>,
    settings: &Rc<RefCell<SnipSettings>>,
    editor_weak: &EditorWeak,
    pop: &gtk::Popover,
    select_on_pick: Option<ToolKind>,
) -> gtk::Box {
    let vbox = gtk::Box::new(gtk::Orientation::Vertical, 8);
    vbox.append(&eyebrow("Colour"));
    vbox.append(&ink_swatch_row(
        kind,
        shared,
        canvas,
        settings,
        editor_weak,
        pop,
        select_on_pick,
    ));

    let size_head = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    let size_lbl = eyebrow("Thickness");
    size_lbl.set_hexpand(true);
    let size_val = gtk::Label::new(Some(&format!("{}", shared.size.value().round() as i32)));
    size_val.add_css_class("pref-value");
    size_head.append(&size_lbl);
    size_head.append(&size_val);
    vbox.append(&size_head);

    let scale = gtk::Scale::new(gtk::Orientation::Horizontal, Some(&shared.size));
    scale.set_draw_value(false);
    scale.set_size_request(232, -1);
    shared
        .size
        .connect_value_changed(move |adj| size_val.set_text(&format!("{}", adj.value().round() as i32)));
    vbox.append(&scale);
    vbox
}

fn ink_swatch_row(
    kind: InkKind,
    shared: &InkShared,
    canvas: &Rc<EditorCanvas>,
    settings: &Rc<RefCell<SnipSettings>>,
    editor_weak: &EditorWeak,
    pop: &gtk::Popover,
    select_on_pick: Option<ToolKind>,
) -> gtk::Box {
    let (palette, current) = {
        let s = canvas.state.borrow();
        match kind {
            InkKind::Pen => (PEN_PALETTE, s.session.pen_color),
            InkKind::Highlighter => (HIGHLIGHTER_PALETTE, s.session.highlighter_color),
        }
    };

    let row = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    row.set_margin_top(2);
    row.set_margin_bottom(4);
    row.set_margin_start(2);
    row.set_margin_end(2);
    for &(name, color) in palette {
        let btn = gtk::Button::new();
        btn.add_css_class("swatch-btn");
        btn.set_tooltip_text(Some(name));
        let hex = color.to_hex();
        if hex == current.to_hex() {
            btn.add_css_class("active");
        }
        let css = gtk::CssProvider::new();
        css.load_from_string(&format!(
            "button {{ background-color: {hex}; background-image: none; }}"
        ));
        #[allow(deprecated)]
        btn.style_context()
            .add_provider(&css, gtk::STYLE_PROVIDER_PRIORITY_APPLICATION + 2);

        let s_ref = Rc::clone(settings);
        let ew = Rc::clone(editor_weak);
        let p_ref = pop.clone();
        let all = Rc::clone(&shared.swatches);
        let hex_c = hex.clone();
        btn.connect_clicked(move |_| {
            for (h, b) in all.borrow().iter() {
                if *h == hex_c {
                    b.add_css_class("active");
                } else {
                    b.remove_css_class("active");
                }
            }
            {
                let mut s = s_ref.borrow_mut();
                match kind {
                    InkKind::Pen => s.pen_color_hex = color.to_hex(),
                    InkKind::Highlighter => s.highlighter_color_hex = format!("{hex_c}7A"),
                }
                let _ = s.save();
            }
            p_ref.popdown();
            with_editor(&ew, |ed| {
                match kind {
                    InkKind::Pen => ed.set_pen_color(color),
                    InkKind::Highlighter => ed.set_highlighter_color(color),
                }
                if let Some(t) = select_on_pick {
                    if ed.canvas.state.borrow().session.tool != t {
                        ed.select_tool(t);
                    }
                }
            });
        });
        row.append(&btn);
        shared.swatches.borrow_mut().push((hex, btn));
    }
    row
}

fn text_controls(
    shared: &InkShared,
    canvas: &Rc<EditorCanvas>,
    settings: &Rc<RefCell<SnipSettings>>,
    editor_weak: &EditorWeak,
    pop: &gtk::Popover,
) -> gtk::Box {
    let vbox = gtk::Box::new(gtk::Orientation::Vertical, 8);
    vbox.append(&eyebrow("Colour"));
    vbox.append(&ink_swatch_row(
        InkKind::Pen,
        shared,
        canvas,
        settings,
        editor_weak,
        pop,
        Some(ToolKind::Text),
    ));

    let (cur_size, cur_pill) = {
        let s = canvas.state.borrow();
        let (f, p) = match &s.active_text {
            Some(edit) => (edit.font_size, edit.pill_bg),
            None => (s.session.font_size, s.session.text_pill_bg),
        };
        (f.clamp(12.0, 96.0), p)
    };
    let size_adj = gtk::Adjustment::new(cur_size, 12.0, 96.0, 2.0, 4.0, 0.0);
    let size_head = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    let size_lbl = eyebrow("Text size");
    size_lbl.set_hexpand(true);
    let size_val = gtk::Label::new(Some(&format!("{} px", cur_size.round() as i32)));
    size_val.add_css_class("pref-value");
    size_head.append(&size_lbl);
    size_head.append(&size_val);
    vbox.append(&size_head);

    let syncing = Rc::new(Cell::new(false));

    let scale = gtk::Scale::new(gtk::Orientation::Horizontal, Some(&size_adj));
    scale.set_draw_value(false);
    scale.set_size_request(232, -1);
    {
        let c_ref = Rc::clone(canvas);
        let s_ref = Rc::clone(settings);
        let sv = size_val.clone();
        let syn = Rc::clone(&syncing);
        size_adj.connect_value_changed(move |adj| {
            let v = adj.value().round();
            sv.set_text(&format!("{} px", v as i32));
            if syn.get() {
                return;
            }
            c_ref.state.borrow_mut().session.font_size = v;
            {
                let mut s = s_ref.borrow_mut();
                s.text_font_size = v;
                let _ = s.save();
            }
            c_ref.update_active_text_style();
        });
    }
    vbox.append(&scale);

    let pill_row = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    pill_row.set_margin_top(2);
    let pill_lbl = gtk::Label::new(Some("Background badge"));
    pill_lbl.add_css_class("sv-pref-title");
    pill_lbl.set_halign(gtk::Align::Start);
    pill_lbl.set_hexpand(true);
    let pill_sw = gtk::Switch::new();
    pill_sw.set_active(cur_pill);
    pill_sw.set_valign(gtk::Align::Center);
    {
        let c_ref = Rc::clone(canvas);
        let s_ref = Rc::clone(settings);
        let syn = Rc::clone(&syncing);
        pill_sw.connect_state_set(move |_, active| {
            if syn.get() {
                return glib::Propagation::Proceed;
            }
            c_ref.state.borrow_mut().session.text_pill_bg = active;
            {
                let mut s = s_ref.borrow_mut();
                s.text_pill_bg = active;
                let _ = s.save();
            }
            c_ref.update_active_text_style();
            glib::Propagation::Proceed
        });
    }
    {
        let c_ref = Rc::clone(canvas);
        let adj = size_adj.clone();
        let sv = size_val.clone();
        let psw = pill_sw.clone();
        let syn = Rc::clone(&syncing);
        pop.connect_map(move |_| {
            let (f, p) = {
                let s = c_ref.state.borrow();
                match &s.active_text {
                    Some(edit) => (edit.font_size, edit.pill_bg),
                    None => (s.session.font_size, s.session.text_pill_bg),
                }
            };
            let clamped = f.clamp(12.0, 96.0).round();
            syn.set(true);
            adj.set_value(clamped);
            sv.set_text(&format!("{} px", clamped as i32));
            psw.set_active(p);
            syn.set(false);
        });
    }
    pill_row.append(&pill_lbl);
    pill_row.append(&pill_sw);
    vbox.append(&pill_row);
    vbox
}

fn fill_controls(
    canvas: &Rc<EditorCanvas>,
    settings: &Rc<RefCell<SnipSettings>>,
    editor_weak: &EditorWeak,
    pop: &gtk::Popover,
) -> gtk::Box {
    let vbox = gtk::Box::new(gtk::Orientation::Vertical, 6);
    vbox.set_margin_top(4);
    vbox.append(&eyebrow("Fill"));

    let row = gtk::Box::new(gtk::Orientation::Horizontal, 7);
    row.set_margin_top(2);
    row.set_margin_bottom(2);
    row.set_margin_start(2);
    row.set_margin_end(2);

    let current = canvas.state.borrow().session.shape_fill.map(|c| c.to_hex());
    let swatches: Rc<RefCell<Vec<(Option<String>, gtk::Button)>>> = Rc::default();

    // "No fill" is drawn as an empty swatch with a red slash, so it cannot be mistaken for
    // the white swatch at the other end of the row.
    let none_btn = gtk::Button::new();
    none_btn.set_tooltip_text(Some("No fill"));
    none_btn.add_css_class("swatch-btn");
    none_btn.add_css_class("swatch-none");
    if current.is_none() {
        none_btn.add_css_class("active");
    }
    {
        let c_ref = Rc::clone(canvas);
        let s_ref = Rc::clone(settings);
        let ew = Rc::clone(editor_weak);
        let p_ref = pop.clone();
        let all = Rc::clone(&swatches);
        none_btn.connect_clicked(move |_| {
            for (h, b) in all.borrow().iter() {
                if h.is_none() {
                    b.add_css_class("active");
                } else {
                    b.remove_css_class("active");
                }
            }
            {
                let mut s = s_ref.borrow_mut();
                s.shape_fill_hex = None;
                let _ = s.save();
            }
            let updated = {
                let mut cs = c_ref.state.borrow_mut();
                cs.session.shape_fill = None;
                cs.session.has_visible_selection()
                    && cs.session.doc.update_selected_style(None, None, Some(None))
            };
            p_ref.popdown();
            if updated {
                c_ref.queue_draw();
            }
            with_editor(&ew, |ed| {
                ed.sync_shape_dots();
                if updated {
                    ed.sync_status();
                    ed.schedule_auto_copy();
                }
            });
        });
    }
    row.append(&none_btn);
    swatches.borrow_mut().push((None, none_btn));

    for &(name, color) in PEN_PALETTE {
        let btn = gtk::Button::new();
        btn.add_css_class("swatch-btn");
        btn.set_tooltip_text(Some(name));
        let hex = color.to_hex();
        if current.as_deref() == Some(hex.as_str()) {
            btn.add_css_class("active");
        }
        let css = gtk::CssProvider::new();
        css.load_from_string(&format!(
            "button {{ background-color: {hex}; background-image: none; }}"
        ));
        #[allow(deprecated)]
        btn.style_context()
            .add_provider(&css, gtk::STYLE_PROVIDER_PRIORITY_APPLICATION + 2);

        let c_ref = Rc::clone(canvas);
        let s_ref = Rc::clone(settings);
        let ew = Rc::clone(editor_weak);
        let p_ref = pop.clone();
        let all = Rc::clone(&swatches);
        let hex_c = hex.clone();
        btn.connect_clicked(move |_| {
            for (h, b) in all.borrow().iter() {
                if h.as_deref() == Some(hex_c.as_str()) {
                    b.add_css_class("active");
                } else {
                    b.remove_css_class("active");
                }
            }
            {
                let mut s = s_ref.borrow_mut();
                s.shape_fill_hex = Some(hex_c.clone());
                let _ = s.save();
            }
            let updated = {
                let mut cs = c_ref.state.borrow_mut();
                cs.session.shape_fill = Some(color);
                cs.session.has_visible_selection()
                    && cs.session.doc.update_selected_style(None, None, Some(Some(color)))
            };
            p_ref.popdown();
            if updated {
                c_ref.queue_draw();
            }
            with_editor(&ew, |ed| {
                ed.sync_shape_dots();
                if updated {
                    ed.sync_status();
                    ed.schedule_auto_copy();
                }
            });
        });
        row.append(&btn);
        swatches.borrow_mut().push((Some(hex), btn));
    }
    vbox.append(&row);
    vbox
}

fn menu_item(kind: Icon, label: &str, shortcut: Option<&str>) -> gtk::Button {
    let btn = gtk::Button::new();
    btn.add_css_class("sv-menu-item");
    let row = gtk::Box::new(gtk::Orientation::Horizontal, 10);
    row.append(&icon(kind));
    let l = gtk::Label::new(Some(label));
    l.set_halign(gtk::Align::Start);
    l.set_hexpand(true);
    row.append(&l);
    if let Some(k) = shortcut {
        let kl = gtk::Label::new(Some(k));
        kl.add_css_class("pref-value");
        kl.set_margin_start(18);
        row.append(&kl);
    }
    btn.set_child(Some(&row));
    btn
}

/// A list of related tools (shapes, or blur/pixelate). The current one is highlighted.
fn build_tool_menu(
    pop: &gtk::Popover,
    items: &[(ToolKind, &str, &str)],
    tool_marks: &Rc<RefCell<Vec<(Vec<ToolKind>, gtk::Widget)>>>,
    editor_weak: &EditorWeak,
    footer: Option<&gtk::Box>,
) {
    let vbox = gtk::Box::new(gtk::Orientation::Vertical, 2);
    for &(tk, label, key) in items {
        let btn = menu_item(tool_icon(tk), label, Some(key));
        let ew = Rc::clone(editor_weak);
        let p_ref = pop.clone();
        btn.connect_clicked(move |_| {
            p_ref.popdown();
            with_editor(&ew, |ed| ed.select_tool(tk));
        });
        tool_marks
            .borrow_mut()
            .push((vec![tk], btn.clone().upcast()));
        vbox.append(&btn);
    }
    if let Some(extra) = footer {
        let rule = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        rule.add_css_class("sv-rule");
        vbox.append(&rule);
        extra.set_margin_top(4);
        extra.set_margin_bottom(6);
        extra.set_margin_start(9);
        extra.set_margin_end(9);
        vbox.append(extra);
    }
    pop.set_child(Some(&vbox));
}

fn build_eraser_popover(canvas: &Rc<EditorCanvas>, editor_weak: &EditorWeak) -> gtk::Popover {
    let pop = new_popover(false);
    let btn = menu_item(Icon::Trash, "Erase everything drawn", None);
    btn.add_css_class("danger");
    btn.set_tooltip_text(Some("Removes all ink and shapes. Ctrl+Z brings them back."));
    let c_ref = Rc::clone(canvas);
    let ew = Rc::clone(editor_weak);
    let p_ref = pop.clone();
    btn.connect_clicked(move |_| {
        p_ref.popdown();
        let changed = c_ref.state.borrow_mut().session.doc.erase_all_ink();
        if changed {
            c_ref.queue_draw();
            with_editor(&ew, |ed| {
                ed.sync_status();
                ed.schedule_auto_copy();
                ed.show_toast("Erased · Ctrl+Z brings it back");
            });
        }
    });
    pop.set_child(Some(&btn));
    pop
}

fn build_settings_popover(
    settings: &Rc<RefCell<SnipSettings>>,
    editor_weak: &EditorWeak,
) -> gtk::Popover {
    let pop = new_popover(false);
    let outer = gtk::Box::new(gtk::Orientation::Vertical, 2);

    type Action = fn(&Rc<EditorWindow>);
    let actions: [(Icon, &str, &str, Action); 4] = [
        (Icon::Image, "Open a picture…", "Ctrl+O", |ed| ed.open_picture_dialog()),
        (Icon::Share, "Share…", "", |ed| ed.share_picture()),
        (Icon::Print, "Print…", "Ctrl+P", |ed| ed.print()),
        (Icon::Folder, "Show the Screenshots folder", "", |ed| ed.open_screenshots_folder()),
    ];
    for (ic, label, key, run) in actions {
        let item = menu_item(ic, label, if key.is_empty() { None } else { Some(key) });
        let ew = Rc::clone(editor_weak);
        let p_ref = pop.clone();
        item.connect_clicked(move |_| {
            p_ref.popdown();
            with_editor(&ew, run);
        });
        outer.append(&item);
    }
    let rule = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    rule.add_css_class("sv-rule");
    outer.append(&rule);

    let vbox = gtk::Box::new(gtk::Orientation::Vertical, 8);
    vbox.set_size_request(280, -1);
    vbox.set_margin_top(4);
    vbox.set_margin_bottom(8);
    vbox.set_margin_start(9);
    vbox.set_margin_end(9);
    outer.append(&vbox);

    vbox.append(&eyebrow("Appearance"));
    let theme_row = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    theme_row.add_css_class("sv-segment");
    theme_row.set_homogeneous(true);
    let theme_btns: Rc<RefCell<Vec<(ThemeMode, gtk::Button)>>> = Rc::default();
    for (mode, label) in [
        (ThemeMode::Auto, "System"),
        (ThemeMode::Dark, "Dark"),
        (ThemeMode::Light, "Light"),
    ] {
        let btn = gtk::Button::with_label(label);
        btn.add_css_class("sv-btn");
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
            with_editor(&ew, |ed| ed.refresh_theme());
        });
        theme_row.append(&btn);
        theme_btns.borrow_mut().push((mode, btn));
    }
    vbox.append(&theme_row);

    let cap_lbl = eyebrow("When taking a snip");
    cap_lbl.set_margin_top(6);
    vbox.append(&cap_lbl);
    let freeze_chk = gtk::CheckButton::with_label("Freeze the screen while picking an area");
    freeze_chk.set_active(settings.borrow().freeze_on_capture);
    freeze_chk.set_tooltip_text(Some(
        "Pauses moving videos and menus as soon as you start a snip. You can always press Space during a snip to freeze or unfreeze.",
    ));
    {
        let s_ref = Rc::clone(settings);
        freeze_chk.connect_toggled(move |c| {
            let mut s = s_ref.borrow_mut();
            s.freeze_on_capture = c.is_active();
            let _ = s.save();
        });
    }
    vbox.append(&freeze_chk);

    let clip_lbl = eyebrow("After a snip");
    clip_lbl.set_margin_top(6);
    vbox.append(&clip_lbl);
    let ac_cap = gtk::CheckButton::with_label("Copy every new snip automatically");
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

    let as_cap = gtk::CheckButton::with_label("Save every new snip in Screenshots");
    as_cap.set_active(settings.borrow().auto_save);
    {
        let s_ref = Rc::clone(settings);
        as_cap.connect_toggled(move |c| {
            let mut s = s_ref.borrow_mut();
            s.auto_save = c.is_active();
            let _ = s.save();
        });
    }
    vbox.append(&as_cap);

    let ac_edit = gtk::CheckButton::with_label("Update clipboard after every edit");
    ac_edit.set_tooltip_text(Some(
        "Off by default so each edit does not fill your clipboard history. Press Ctrl+C or Copy when finished.",
    ));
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

    let border_chk = gtk::CheckButton::with_label("Add a border to every snip");
    border_chk.set_active(settings.borrow().snip_border);
    {
        let s_ref = Rc::clone(settings);
        let ew = Rc::clone(editor_weak);
        border_chk.connect_toggled(move |c| {
            {
                let mut s = s_ref.borrow_mut();
                s.snip_border = c.is_active();
                let _ = s.save();
            }
            with_editor(&ew, |ed| ed.sync_border());
        });
    }
    vbox.append(&border_chk);

    let keys_lbl = eyebrow("Shortcuts");
    keys_lbl.set_margin_top(6);
    vbox.append(&keys_lbl);
    let grid = gtk::Grid::new();
    grid.set_row_spacing(5);
    grid.set_column_spacing(18);
    for (i, (what, key)) in [
        ("New snip", "Win+Shift+S"),
        ("Record screen", "Win+Shift+R"),
        ("Freeze / unfreeze screen", "Space"),
        ("Pick a tool", "P  H  E  A  T  B  C"),
        ("Undo / redo", "Ctrl+Z / Ctrl+Y"),
        ("Copy / save", "Ctrl+C / Ctrl+S"),
        ("Crop", "Ctrl+R"),
        ("Zoom", "Pinch or Ctrl+scroll"),
        ("Straight lines, squares", "hold Shift"),
    ]
    .into_iter()
    .enumerate()
    {
        let a = gtk::Label::new(Some(what));
        a.set_halign(gtk::Align::Start);
        a.set_hexpand(true);
        a.add_css_class("sv-shortcut-name");
        let b = gtk::Label::new(Some(key));
        b.set_halign(gtk::Align::End);
        b.add_css_class("pref-value");
        grid.attach(&a, 0, i as i32, 1, 1);
        grid.attach(&b, 1, i as i32, 1, 1);
    }
    vbox.append(&grid);

    pop.set_child(Some(&outer));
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
            y: 112.0,
            w: 444.0,
            h: 50.0,
        },
        color: Color::rgb(0.231, 0.510, 0.965),
        width: 3.5,
        fill: None,
        radius: 8.0,
    });
    // Arrow pointing at release notes
    doc.push_annotation(Annotation::Arrow {
        start: (640.0, 318.0),
        end: (575.0, 262.0),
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
        center: (112.0, 112.0),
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
        pill_bg: false,
    });

    let crop = if crop_mode {
        Some(RectI::new(82, 70, 690, 355))
    } else {
        None
    };
    (doc, crop)
}

#[cfg(test)]
mod responsive_tests {
    use super::ResponsiveStep;

    #[test]
    fn responsive_collapse_preserves_editing_icons_until_space_labels_and_capture_toggles_fold() {
        assert_eq!(ResponsiveStep::ALL.len(), 15);

        // First three steps only reclaim spacing and button text labels — zero icons hidden.
        for step in [
            ResponsiveStep::Full,
            ResponsiveStep::CompactSpacing,
            ResponsiveStep::IconOnlyCopy,
            ResponsiveStep::IconOnlyNew,
        ] {
            assert!(!step.hides_delay());
            assert!(!step.hides_area());
            assert!(!step.hides_kind());
            assert!(!step.hides_picker());
            assert!(!step.shows_overflow());
        }

        // Capture setup controls (Delay -> Area -> Photo|Video) move to overflow before ANY tool icon.
        for step in [
            ResponsiveStep::HideDelay,
            ResponsiveStep::HideArea,
            ResponsiveStep::HideKind,
        ] {
            assert!(step.shows_overflow());
            assert!(!step.hides_picker());
            assert!(!step.hides_ocr());
            assert!(!step.hides_select());
            assert!(!step.hides_eraser());
            assert!(!step.hides_highlighter());
            assert!(!step.hides_crop());
            assert!(!step.hides_redact());
            assert!(!step.hides_text());
        }

        // Editing tools collapse strictly one at a time in priority order, with dividers cleanup.
        let hidden_counts: Vec<usize> = ResponsiveStep::ALL
            .iter()
            .map(|s| {
                [
                    s.hides_delay(),
                    s.hides_area(),
                    s.hides_kind(),
                    s.hides_picker(),
                    s.hides_ocr(),
                    s.hides_select(),
                    s.hides_eraser(),
                    s.hides_highlighter(),
                    s.hides_crop(),
                    s.hides_redact(),
                    s.hides_text(),
                ]
                .into_iter()
                .filter(|b| *b)
                .count()
            })
            .collect();
        assert_eq!(hidden_counts, vec![0, 0, 0, 0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11]);
        assert!(ResponsiveStep::HideHighlighter.shows_sep2());
        assert!(!ResponsiveStep::HideCrop.shows_sep2());
        assert!(ResponsiveStep::HideRedact.shows_sep1());
        assert!(!ResponsiveStep::HideText.shows_sep1());
    }
}
