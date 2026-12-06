use gtk::prelude::*;
use gtk::{gdk, gio};
use snipv_core::{SnipSettings, ThemeMode};

pub const EDITOR_W: i32 = 1080;
pub const EDITOR_H: i32 = 720;

pub const BASE_CSS: &str = r#"
/* ==================== DESIGN TOKENS ==================== */
.dark-theme {
  --sv-surface: rgba(28, 29, 34, 0.97);
  --sv-well: rgba(15, 16, 20, 0.72);
  --sv-fg: #ECEEF2;
  --sv-muted: #9AA1AD;
  --sv-line: rgba(255, 255, 255, 0.09);
  --sv-hover: rgba(255, 255, 255, 0.09);
  --sv-press: rgba(255, 255, 255, 0.14);
  --sv-group: rgba(255, 255, 255, 0.045);
  --sv-accent: #3D7EF0;
  --sv-accent-hover: #5590F5;
  --sv-active-bg: rgba(77, 141, 255, 0.24);
  --sv-active-fg: #D6E5FF;
  --sv-pop: #25262C;
  --sv-pop-line: rgba(255, 255, 255, 0.12);
  --sv-shadow: rgba(0, 0, 0, 0.55);
  --sv-danger: #FF8A84;
  --sv-danger-bg: rgba(239, 68, 68, 0.16);
  --sv-danger-solid: #DC2626;
  --sv-toast-bg: #F2F3F5;
  --sv-toast-fg: #17181C;
}
.light-theme {
  --sv-surface: rgba(247, 248, 250, 0.97);
  --sv-well: rgba(228, 231, 237, 0.80);
  --sv-fg: #1B1F26;
  --sv-muted: #606875;
  --sv-line: rgba(15, 23, 42, 0.10);
  --sv-hover: rgba(15, 23, 42, 0.07);
  --sv-press: rgba(15, 23, 42, 0.12);
  --sv-group: rgba(15, 23, 42, 0.04);
  --sv-accent: #2463DB;
  --sv-accent-hover: #1B55C4;
  --sv-active-bg: rgba(36, 99, 219, 0.14);
  --sv-active-fg: #1A4FB5;
  --sv-pop: #FFFFFF;
  --sv-pop-line: rgba(15, 23, 42, 0.12);
  --sv-shadow: rgba(15, 23, 42, 0.22);
  --sv-danger: #C02626;
  --sv-danger-bg: rgba(220, 38, 38, 0.09);
  --sv-danger-solid: #DC2626;
  --sv-toast-bg: #22242A;
  --sv-toast-fg: #F4F5F7;
}

window.snipv-window, window.snipv-overlay {
  background: transparent;
  color: var(--sv-fg);
}
window.snipv-window.csd {
  border-radius: 14px;
  box-shadow: 0 18px 48px var(--sv-shadow), 0 2px 10px rgba(0, 0, 0, 0.22);
}
window.snipv-window.csd.maximized, window.snipv-window.csd.fullscreen,
window.snipv-window.csd.tiled {
  border-radius: 0;
  box-shadow: none;
}

.dark-theme .snipv-preview-backdrop {
  background-image: linear-gradient(135deg, #1b2334 0%, #2a2f4a 52%, #161a26 100%);
}
.light-theme .snipv-preview-backdrop {
  background-image: linear-gradient(135deg, #cfdcf2 0%, #dcdff5 52%, #e6eaf1 100%);
}

/* ==================== EDITOR FRAME ==================== */
.snipv-frame {
  border-radius: 14px;
  background-color: var(--sv-surface);
  border: 1px solid var(--sv-line);
  color: var(--sv-fg);
}
window.maximized .snipv-frame, window.fullscreen .snipv-frame, window.tiled .snipv-frame {
  border-radius: 0;
  border-color: transparent;
}
.snipv-frame.preview-shadow {
  box-shadow: 0 18px 48px var(--sv-shadow), 0 2px 10px rgba(0, 0, 0, 0.22);
}

/* ==================== TITLE BAR & TOOLBAR ==================== */
.snipv-titlebar {
  min-height: 34px;
  padding: 2px 4px 0 10px;
}
.sv-title-label {
  font-size: 12.5px;
  font-weight: 500;
  color: var(--sv-fg);
}
button.sv-win-btn {
  min-width: 34px;
  min-height: 30px;
  padding: 0;
  border-radius: 7px;
  background-color: transparent;
  background-image: none;
  border: none;
  box-shadow: none;
  outline: none;
  color: var(--sv-fg);
  transition: background-color 110ms ease-out, color 110ms ease-out;
}
button.sv-win-btn:hover { background-color: var(--sv-hover); }
button.sv-win-btn:active { background-color: var(--sv-press); }
button.sv-win-btn.close:hover { background-color: #DC2626; color: #ffffff; }
button.sv-win-btn.close:active { background-color: #B91C1C; color: #ffffff; }

.snipv-toolbar {
  padding: 4px 8px 6px;
  border-bottom: 1px solid var(--sv-line);
}
.snipv-toolbar.compact {
  padding: 4px 6px 5px;
}

.sv-group {
  border-radius: 8px;
  padding: 0;
  background-color: transparent;
}

.sv-capture-kind {
  border-radius: 8px;
  padding: 2px;
  background-color: var(--sv-group);
  border: 1px solid var(--sv-line);
}
.sv-capture-kind button.sv-btn {
  min-width: 32px;
  min-height: 30px;
  border-radius: 6px;
}
.sv-capture-kind button.sv-btn.active {
  background-color: var(--sv-pop);
  color: var(--sv-fg);
  box-shadow: inset 0 -2.5px 0 0 var(--sv-accent), 0 1px 2px rgba(0, 0, 0, 0.16);
}

.sv-sep {
  min-width: 1px;
  min-height: 18px;
  margin: 7px 5px;
  background-color: var(--sv-line);
}
.snipv-toolbar.compact .sv-sep {
  margin: 7px 3px;
}
.snipv-toolbar.compact button.sv-primary {
  padding: 0 10px 0 8px;
}
.snipv-toolbar button.sv-btn, .snipv-toolbar menubutton.sv-btn > button {
  min-width: 30px;
  min-height: 32px;
}
.snipv-toolbar .sv-split > button.sv-btn {
  min-width: 28px;
}
.snipv-toolbar .sv-split > menubutton.sv-btn > button {
  min-width: 14px;
}
.snipv-toolbar menubutton.sv-btn.delay > button {
  padding: 0 4px 0 6px;
}
.snipv-toolbar button.sv-primary, .snipv-toolbar button.sv-secondary {
  min-height: 32px;
  padding: 0 11px 0 9px;
}
.snipv-toolbar button.sv-secondary.icon-only,
.snipv-toolbar button.sv-primary.icon-only,
.snipv-toolbar.compact button.sv-primary.icon-only {
  min-width: 32px;
  padding: 0;
}

/* Flat icon button */
button.sv-btn, menubutton.sv-btn > button {
  min-width: 34px;
  min-height: 34px;
  padding: 0;
  border-radius: 8px;
  background-color: transparent;
  background-image: none;
  border: none;
  box-shadow: none;
  outline: none;
  color: var(--sv-fg);
  font-size: 13px;
  font-weight: 500;
  transition: background-color 110ms ease-out, color 110ms ease-out;
}
button.sv-btn:hover, menubutton.sv-btn > button:hover {
  background-color: var(--sv-hover);
}
button.sv-btn:active, menubutton.sv-btn > button:active,
menubutton.sv-btn > button:checked {
  background-color: var(--sv-press);
}
button.sv-btn:disabled { opacity: 0.32; }
button.sv-btn:focus-visible, menubutton.sv-btn > button:focus-visible {
  box-shadow: inset 0 0 0 2px var(--sv-accent);
}
button.sv-btn.active {
  background-color: var(--sv-active-bg);
  color: var(--sv-active-fg);
}
button.sv-btn.small, menubutton.sv-btn.small > button {
  min-width: 26px;
  min-height: 26px;
  border-radius: 7px;
}
menubutton.sv-btn.delay > button { padding: 0 8px; font-size: 12.5px; font-weight: 600; }
button.sv-btn.text {
  padding: 0 10px;
  font-feature-settings: "tnum";
}

/* Tool + little arrow joined into one control */
.sv-split { border-radius: 8px; transition: background-color 110ms ease-out; }
.sv-split > button.sv-btn {
  min-width: 32px;
  border-radius: 8px 0 0 8px;
}
.sv-split > menubutton.sv-btn > button {
  min-width: 16px;
  border-radius: 0 8px 8px 0;
  color: var(--sv-muted);
}
.sv-split > menubutton.sv-btn > button:hover { color: var(--sv-fg); }
.sv-split.active { background-color: var(--sv-active-bg); }
.sv-split.active > button.sv-btn,
.sv-split.active > menubutton.sv-btn > button { color: var(--sv-active-fg); }

.sv-split.small { border-radius: 7px; }
.sv-split.small > button.sv-btn {
  min-width: 26px;
  min-height: 26px;
  border-radius: 7px 0 0 7px;
}
.sv-split.small > menubutton.sv-btn > button {
  min-width: 14px;
  min-height: 26px;
  border-radius: 0 7px 7px 0;
}

/* Filled buttons */
button.sv-primary, button.sv-secondary {
  min-height: 34px;
  padding: 0 14px 0 11px;
  border-radius: 9px;
  font-size: 13px;
  font-weight: 600;
  background-image: none;
  border: none;
  box-shadow: none;
  outline: none;
  transition: background-color 110ms ease-out;
}
button.sv-primary { background-color: var(--sv-accent); color: #ffffff; }
button.sv-primary:hover { background-color: var(--sv-accent-hover); }
button.sv-secondary {
  background-color: var(--sv-hover);
  color: var(--sv-fg);
  box-shadow: inset 0 0 0 1px var(--sv-line);
}
button.sv-secondary:hover { background-color: var(--sv-press); }
button.sv-primary:focus-visible, button.sv-secondary:focus-visible {
  box-shadow: 0 0 0 2px var(--sv-surface), 0 0 0 4px var(--sv-accent);
}
button.sv-primary.compact, button.sv-secondary.compact {
  min-height: 30px;
  border-radius: 8px;
}
/* Cancel / Crop in the bottom bar: same height as the zoom buttons so the bar never grows */
button.sv-primary.inline, button.sv-secondary.inline {
  min-height: 26px;
  border-radius: 7px;
  padding: 0 11px 0 8px;
  font-size: 12.5px;
}
.crop-inline .sv-status-label { margin: 0 6px 0 0; }

/* ==================== CANVAS ==================== */
.canvas-well { background-color: var(--sv-well); }

/* ==================== STATUS BAR ==================== */
.sv-status {
  padding: 4px 8px 4px 14px;
  border-top: 1px solid var(--sv-line);
}
.sv-status-label {
  font-size: 12px;
  font-weight: 500;
  font-feature-settings: "tnum";
  color: var(--sv-muted);
}

/* ==================== FLOATING PIECES ==================== */
.toast-pill {
  padding: 7px 16px 7px 12px;
  border-radius: 999px;
  background-color: var(--sv-toast-bg);
  color: var(--sv-toast-fg);
  font-size: 12.5px;
  font-weight: 600;
  box-shadow: 0 8px 22px rgba(0, 0, 0, 0.32);
  margin: 6px 12px 16px;
}

.capture-pill, .text-actions-bar, .shapes-subbar {
  border-radius: 13px;
  padding: 5px;
  background-color: var(--sv-pop);
  border: 1px solid var(--sv-pop-line);
  box-shadow: 0 12px 32px var(--sv-shadow), 0 2px 6px rgba(0, 0, 0, 0.18);
  color: var(--sv-fg);
  margin: 6px 12px 18px;
}
.shapes-subbar {
  border-radius: 12px;
  padding: 4px 6px;
  margin: 10px 12px 0;
}
.color-dot {
  min-width: 14px;
  min-height: 14px;
  border-radius: 999px;
  box-shadow: inset 0 0 0 1px rgba(128, 128, 128, 0.45);
}
.color-dot.dot-none {
  background-color: var(--sv-pop);
  background-image: linear-gradient(to top right,
    transparent calc(50% - 1.1px), var(--sv-danger-solid) calc(50% - 1.1px),
    var(--sv-danger-solid) calc(50% + 1.1px), transparent calc(50% + 1.1px));
}
.sv-home-pane {
  background-color: var(--sv-surface);
  padding: 24px 20px;
}
.sv-home-title {
  font-size: 14px;
  font-weight: 500;
  color: var(--sv-fg);
}
.sv-home-sub {
  font-size: 12.5px;
  color: var(--sv-muted);
}
.capture-pill {
  margin-bottom: 8px;
}
.capture-pill button.sv-btn { padding: 0 12px 0 9px; font-weight: 600; }
.capture-pill button.sv-btn.icon-only { padding: 0; }
.text-actions-bar .sv-status-label { margin: 0 8px 0 10px; }

.capture-hint {
  padding: 5px 13px;
  border-radius: 999px;
  background-color: rgba(18, 19, 24, 0.78);
  color: rgba(255, 255, 255, 0.92);
  font-size: 12.5px;
  font-weight: 500;
}

.hidden-text-input,
.hidden-text-input text {
  opacity: 0;
  background: transparent;
  background-image: none;
  border: none;
  box-shadow: none;
  caret-color: transparent;
}

/* ==================== POPOVERS ==================== */
popover.sv-pop { background: transparent; }
popover.sv-pop > contents {
  border-radius: 12px;
  padding: 6px;
  background-color: var(--sv-pop);
  background-image: none;
  border: 1px solid var(--sv-pop-line);
  box-shadow: 0 12px 32px var(--sv-shadow), 0 2px 6px rgba(0, 0, 0, 0.18);
  color: var(--sv-fg);
}
popover.sv-pop.padded > contents { padding: 12px 14px; }

button.sv-menu-item {
  min-height: 34px;
  padding: 0 14px 0 9px;
  border-radius: 8px;
  background-color: transparent;
  background-image: none;
  border: none;
  box-shadow: none;
  outline: none;
  color: var(--sv-fg);
  font-size: 13px;
  font-weight: 500;
}
button.sv-menu-item:hover, button.sv-menu-item:focus-visible { background-color: var(--sv-hover); }
button.sv-menu-item.active { background-color: var(--sv-active-bg); color: var(--sv-active-fg); }
button.sv-menu-item.danger { color: var(--sv-danger); }
button.sv-menu-item.danger:hover { background-color: var(--sv-danger-bg); }

.sv-rule { min-height: 1px; margin: 5px 4px; background-color: var(--sv-line); }
.pref-eyebrow {
  font-size: 11.5px;
  font-weight: 600;
  color: var(--sv-muted);
}
.sv-shortcut-name { font-size: 12.5px; color: var(--sv-fg); }
.pref-value {
  font-size: 11.5px;
  font-weight: 600;
  font-feature-settings: "tnum";
  color: var(--sv-muted);
}

button.swatch-btn {
  min-width: 26px;
  min-height: 26px;
  padding: 0;
  border-radius: 999px;
  border: none;
  background-image: none;
  outline: none;
  box-shadow: inset 0 0 0 1px rgba(128, 128, 128, 0.45);
  transition: box-shadow 110ms ease-out;
}
button.swatch-btn.swatch-none {
  background-color: var(--sv-pop);
  background-image: linear-gradient(to top right,
    transparent calc(50% - 1.2px), var(--sv-danger-solid) calc(50% - 1.2px),
    var(--sv-danger-solid) calc(50% + 1.2px), transparent calc(50% + 1.2px));
}
button.swatch-btn:hover {
  box-shadow: inset 0 0 0 1px rgba(128, 128, 128, 0.45), 0 0 0 2px var(--sv-pop), 0 0 0 4px var(--sv-press);
}
button.swatch-btn.active {
  box-shadow: inset 0 0 0 1px rgba(128, 128, 128, 0.45), 0 0 0 2px var(--sv-pop), 0 0 0 4px var(--sv-accent);
}

/* Segmented choice (theme) */
.sv-segment {
  border-radius: 9px;
  padding: 3px;
  background-color: var(--sv-hover);
}
.sv-segment button.sv-btn {
  min-height: 28px;
  min-width: 0;
  padding: 0 12px;
  border-radius: 7px;
  font-size: 12.5px;
}
.sv-segment button.sv-btn.active {
  background-color: var(--sv-pop);
  color: var(--sv-fg);
  box-shadow: 0 1px 3px rgba(0, 0, 0, 0.28), inset 0 0 0 1px var(--sv-line);
}

popover.sv-pop scale { padding: 6px 0; min-height: 16px; }
popover.sv-pop scale trough {
  min-width: 40px;
  min-height: 4px;
  border-radius: 999px;
  background-color: var(--sv-press);
  border: none;
}
popover.sv-pop scale highlight {
  min-width: 4px;
  min-height: 4px;
  border-radius: 999px;
  background-color: var(--sv-accent);
  border: none;
}
popover.sv-pop scale slider {
  min-width: 16px;
  min-height: 16px;
  margin: -6px;
  border-radius: 999px;
  background-color: #ffffff;
  background-image: none;
  border: none;
  box-shadow: 0 1px 4px rgba(0, 0, 0, 0.45), 0 0 0 1px rgba(0, 0, 0, 0.10);
}
popover.sv-pop checkbutton { font-size: 13px; color: var(--sv-fg); padding: 3px 0; }
popover.sv-pop checkbutton check {
  min-width: 16px;
  min-height: 16px;
  margin-right: 8px;
  border-radius: 5px;
  border: none;
  background-image: none;
  background-color: var(--sv-press);
  box-shadow: inset 0 0 0 1px var(--sv-pop-line);
  color: transparent;
}
popover.sv-pop checkbutton check:checked {
  background-color: var(--sv-accent);
  box-shadow: none;
  color: #ffffff;
}

/* ==================== RECORDING BAR & VIDEO REVIEW ==================== */
.rec-bar {
  border-radius: 13px;
  padding: 5px 8px;
  background-color: var(--sv-pop);
  border: 1px solid var(--sv-pop-line);
  box-shadow: 0 12px 32px var(--sv-shadow), 0 2px 6px rgba(0, 0, 0, 0.22);
  color: var(--sv-fg);
  margin: 10px;
}
.rec-timer {
  font-size: 13px;
  font-weight: 700;
  font-variant-numeric: tabular-nums;
  color: var(--sv-fg);
  padding: 0 6px;
}
button.sv-btn.danger {
  background-color: var(--sv-danger-solid);
  color: #ffffff;
  font-weight: 600;
  padding: 0 12px 0 9px;
}
button.sv-btn.danger:hover { opacity: 0.90; }
window.snipv-recbar { background: transparent; color: var(--sv-fg); }
/* The bar's window is only a little larger than the bar, so the shadow must stay small
   or it gets cut off into a visible box. */
window.snipv-recbar .rec-bar {
  box-shadow: 0 2px 7px rgba(0, 0, 0, 0.30), 0 0 0 1px var(--sv-pop-line);
  border-color: transparent;
}
.rec-source { color: var(--sv-muted); margin: 0 1px; }
button.sv-btn.rec-discard { color: var(--sv-muted); }
button.sv-btn.rec-discard:hover { color: var(--sv-fg); }
button.sv-btn.rec-discard.armed {
  padding: 0 11px 0 8px;
  color: var(--sv-danger);
  background-color: var(--sv-danger-bg);
  font-weight: 600;
}

.sv-seg-mini {
  border-radius: 8px;
  padding: 2px;
  background-color: var(--sv-hover);
}
.sv-seg-mini button.sv-btn {
  min-height: 26px;
  padding: 0 9px;
  border-radius: 6px;
  font-size: 12px;
  font-weight: 600;
}
.sv-seg-mini button.sv-btn.active {
  background-color: var(--sv-pop);
  color: var(--sv-fg);
  box-shadow: 0 1px 2px rgba(0, 0, 0, 0.22), inset 0 0 0 1px var(--sv-line);
}

.video-review-stage {
  background-color: var(--sv-well);
  padding: 16px;
}
.video-trim-bar {
  border-radius: 12px;
  padding: 8px 14px;
  background-color: var(--sv-pop);
  border: 1px solid var(--sv-pop-line);
  box-shadow: 0 6px 20px var(--sv-shadow);
  color: var(--sv-fg);
}
.trim-track { color: var(--sv-accent); min-height: 30px; }
.video-frame { border-radius: 10px; background-color: #000000; }
button.sv-btn.labelled { padding: 0 11px 0 8px; font-weight: 500; }
button.sv-secondary:disabled { opacity: 0.38; }
"#;

pub fn dynamic_css(settings: &SnipSettings, is_dark: bool) -> String {
    let op = settings.glass_opacity.clamp(0.55, 0.98);
    if is_dark {
        format!(
            ".dark-theme .snipv-frame.glass {{ background-color: rgba(28, 29, 34, {op:.3}); }}\n\
             .dark-theme .capture-pill.glass {{ background-color: rgba(37, 38, 44, 0.90); }}\n\
             tooltip, tooltip.background {{\n\
               background-color: rgba(42, 44, 51, 0.98);\n\
               border: 1px solid rgba(255, 255, 255, 0.14);\n\
               border-radius: 8px;\n\
               padding: 5px 10px;\n\
               box-shadow: 0 6px 18px rgba(0, 0, 0, 0.45);\n\
             }}\n\
             tooltip label {{ color: #F3F4F6; font-size: 12px; font-weight: 500; }}\n"
        )
    } else {
        let light_op = (op + 0.10).clamp(0.65, 0.98);
        format!(
            ".light-theme .snipv-frame.glass {{ background-color: rgba(247, 248, 250, {light_op:.3}); }}\n\
             .light-theme .capture-pill.glass {{ background-color: rgba(255, 255, 255, 0.94); }}\n\
             tooltip, tooltip.background {{\n\
               background-color: rgba(255, 255, 255, 0.98);\n\
               border: 1px solid rgba(15, 23, 42, 0.14);\n\
               border-radius: 8px;\n\
               padding: 5px 10px;\n\
               box-shadow: 0 6px 18px rgba(15, 23, 42, 0.18);\n\
             }}\n\
             tooltip label {{ color: #0F172A; font-size: 12px; font-weight: 500; }}\n"
        )
    }
}

pub fn load_css(dynamic: &str) -> gtk::CssProvider {
    let dyn_provider = gtk::CssProvider::new();
    if let Some(display) = gdk::Display::default() {
        let base = gtk::CssProvider::new();
        base.load_from_string(BASE_CSS);
        gtk::style_context_add_provider_for_display(
            &display,
            &base,
            gtk::STYLE_PROVIDER_PRIORITY_APPLICATION,
        );
        dyn_provider.load_from_string(dynamic);
        gtk::style_context_add_provider_for_display(
            &display,
            &dyn_provider,
            gtk::STYLE_PROVIDER_PRIORITY_APPLICATION + 1,
        );
    }
    dyn_provider
}

pub fn resolve_is_dark(mode: ThemeMode) -> bool {
    match mode {
        ThemeMode::Dark => true,
        ThemeMode::Light => false,
        ThemeMode::Auto => gnome_prefers_dark(),
    }
}

pub fn gnome_prefers_dark() -> bool {
    if let Some(src) = gio::SettingsSchemaSource::default() {
        if src.lookup("org.gnome.desktop.interface", true).is_some() {
            let s = gio::Settings::new("org.gnome.desktop.interface");
            return s.string("color-scheme").as_str() == "prefer-dark";
        }
    }
    true
}

pub fn apply_theme_classes(root: &impl IsA<gtk::Widget>, is_dark: bool) {
    if is_dark {
        root.add_css_class("dark-theme");
        root.remove_css_class("light-theme");
    } else {
        root.add_css_class("light-theme");
        root.remove_css_class("dark-theme");
    }
    if let Some(s) = gtk::Settings::default() {
        s.set_gtk_interface_color_scheme(if is_dark {
            gtk::InterfaceColorScheme::Dark
        } else {
            gtk::InterfaceColorScheme::Light
        });
    }
}
