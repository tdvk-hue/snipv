use gtk::prelude::*;
use gtk::{gdk, gio};
use snipv_core::{SnipSettings, ThemeMode};

pub const EDITOR_W: i32 = 1040;
pub const EDITOR_H: i32 = 720;

pub const BASE_CSS: &str = r#"
window.snipv-window, window.snipv-overlay {
  background: transparent;
}

.dark-theme .snipv-preview-backdrop {
  background-image: linear-gradient(135deg, #090d16 0%, #17153b 52%, #070a12 100%);
}
.light-theme .snipv-preview-backdrop {
  background-image: linear-gradient(135deg, #dbeafe 0%, #e0e7ff 52%, #eef2f6 100%);
}

/* ==================== MAIN EDITOR FRAME ==================== */
.snipv-frame {
  border-radius: 16px;
  transition: background-color 140ms ease-out;
}
.dark-theme .snipv-frame {
  background-color: rgba(16, 17, 22, 0.96);
  background-image: linear-gradient(to bottom, rgba(255, 255, 255, 0.045), rgba(255, 255, 255, 0.0) 18%);
  border: 1px solid rgba(255, 255, 255, 0.11);
  box-shadow: 0 24px 64px rgba(0, 0, 0, 0.65), 0 4px 16px rgba(0, 0, 0, 0.40);
}
.light-theme .snipv-frame {
  background-color: rgba(250, 251, 253, 0.96);
  background-image: linear-gradient(to bottom, rgba(255, 255, 255, 0.80), rgba(255, 255, 255, 0.0) 20%);
  border: 1px solid rgba(15, 23, 42, 0.12);
  box-shadow: 0 22px 54px rgba(15, 23, 42, 0.18), 0 4px 14px rgba(15, 23, 42, 0.08);
}

/* ==================== TOP TOOLBAR ==================== */
.snipv-toolbar {
  padding: 8px 12px;
}
.dark-theme .snipv-toolbar {
  border-bottom: 1px solid rgba(255, 255, 255, 0.08);
}
.light-theme .snipv-toolbar {
  border-bottom: 1px solid rgba(15, 23, 42, 0.08);
}

.snipv-tool-group {
  border-radius: 11px;
  padding: 3px;
}
.dark-theme .snipv-tool-group {
  background-color: rgba(255, 255, 255, 0.05);
  border: 1px solid rgba(255, 255, 255, 0.085);
}
.light-theme .snipv-tool-group {
  background-color: rgba(15, 23, 42, 0.045);
  border: 1px solid rgba(15, 23, 42, 0.08);
}

.snipv-sep {
  min-width: 1px;
  min-height: 20px;
  margin: 4px 3px;
}
.dark-theme .snipv-sep { background-color: rgba(255, 255, 255, 0.10); }
.light-theme .snipv-sep { background-color: rgba(15, 23, 42, 0.10); }

.snipv-title { font-size: 13px; font-weight: 700; letter-spacing: 0.1px; }
.dark-theme .snipv-title { color: rgba(243, 244, 246, 0.96); }
.light-theme .snipv-title { color: #0F172A; }

button.tool-btn, button.action-btn,
menubutton.tool-btn > button, menubutton.action-btn > button {
  min-width: 30px;
  min-height: 30px;
  padding: 0 7px;
  border-radius: 8px;
  background-color: transparent;
  background-image: none;
  border: 1px solid transparent;
  box-shadow: none;
  font-size: 12px;
  font-weight: 600;
  transition: background-color 100ms ease-out, border-color 100ms ease-out;
}
.dark-theme button.tool-btn, .dark-theme button.action-btn,
.dark-theme menubutton.tool-btn > button, .dark-theme menubutton.action-btn > button {
  color: rgba(229, 231, 235, 0.85);
}
.dark-theme button.tool-btn:hover, .dark-theme button.action-btn:hover,
.dark-theme menubutton.tool-btn > button:hover, .dark-theme menubutton.action-btn > button:hover {
  background-color: rgba(255, 255, 255, 0.10);
  color: #ffffff;
}
.dark-theme button.tool-btn.active,
.dark-theme menubutton.tool-btn.active > button {
  background-color: rgba(59, 130, 246, 0.28);
  border-color: rgba(96, 165, 250, 0.55);
  color: #ffffff;
}

.light-theme button.tool-btn, .light-theme button.action-btn,
.light-theme menubutton.tool-btn > button, .light-theme menubutton.action-btn > button {
  color: #334155;
}
.light-theme button.tool-btn:hover, .light-theme button.action-btn:hover,
.light-theme menubutton.tool-btn > button:hover, .light-theme menubutton.action-btn > button:hover {
  background-color: rgba(15, 23, 42, 0.08);
  color: #0F172A;
}
.light-theme button.tool-btn.active,
.light-theme menubutton.tool-btn.active > button {
  background-color: rgba(37, 99, 235, 0.16);
  border-color: rgba(37, 99, 235, 0.48);
  color: #1D4ED8;
}

button.primary-pill {
  min-height: 30px;
  padding: 0 13px;
  border-radius: 9px;
  font-size: 12px;
  font-weight: 700;
  background-color: #2563EB;
  background-image: none;
  color: #ffffff;
  border: 1px solid rgba(255, 255, 255, 0.14);
  box-shadow: none;
}
button.primary-pill:hover { background-color: #1D4ED8; }

button.new-snip-btn {
  min-height: 30px;
  padding: 0 12px;
  border-radius: 9px;
  font-size: 12px;
  font-weight: 700;
  background-color: #2563EB;
  background-image: none;
  color: #ffffff;
  border: none;
  box-shadow: none;
}
button.new-snip-btn:hover { background-color: #1D4ED8; }

button.danger-pill {
  min-height: 28px;
  padding: 0 11px;
  border-radius: 8px;
  font-size: 11.5px;
  font-weight: 600;
  background-image: none;
  box-shadow: none;
}
.dark-theme button.danger-pill {
  background-color: rgba(239, 68, 68, 0.18);
  border: 1px solid rgba(248, 113, 113, 0.35);
  color: #FCA5A5;
}
.dark-theme button.danger-pill:hover {
  background-color: rgba(220, 38, 38, 0.80);
  color: #ffffff;
}
.light-theme button.danger-pill {
  background-color: rgba(239, 68, 68, 0.10);
  border: 1px solid rgba(220, 38, 38, 0.25);
  color: #B91C1C;
}
.light-theme button.danger-pill:hover {
  background-color: #DC2626;
  color: #ffffff;
}

button.secondary-pill {
  min-height: 28px;
  padding: 0 11px;
  border-radius: 8px;
  font-size: 11.5px;
  font-weight: 600;
  background-image: none;
  box-shadow: none;
}
.dark-theme button.secondary-pill {
  background-color: rgba(255, 255, 255, 0.08);
  border: 1px solid rgba(255, 255, 255, 0.12);
  color: rgba(243, 244, 246, 0.92);
}
.dark-theme button.secondary-pill:hover { background-color: rgba(255, 255, 255, 0.15); }
.light-theme button.secondary-pill {
  background-color: rgba(15, 23, 42, 0.06);
  border: 1px solid rgba(15, 23, 42, 0.10);
  color: #0F172A;
}
.light-theme button.secondary-pill:hover { background-color: rgba(15, 23, 42, 0.11); }

/* ==================== FLOATING OVERLAY PILL & CROP BAR ==================== */
.capture-pill {
  border-radius: 14px;
  padding: 6px 8px;
}
.dark-theme .capture-pill {
  background-color: rgba(18, 19, 25, 0.90);
  border: 1px solid rgba(255, 255, 255, 0.14);
  box-shadow: 0 16px 40px rgba(0, 0, 0, 0.55);
}
.light-theme .capture-pill {
  background-color: rgba(252, 252, 254, 0.92);
  border: 1px solid rgba(15, 23, 42, 0.14);
  box-shadow: 0 14px 36px rgba(15, 23, 42, 0.22);
}

.crop-confirm-bar {
  border-radius: 12px;
  padding: 6px 10px;
}
.dark-theme .crop-confirm-bar {
  background-color: rgba(20, 22, 29, 0.94);
  border: 1px solid rgba(255, 255, 255, 0.14);
  box-shadow: 0 10px 28px rgba(0, 0, 0, 0.50);
}
.light-theme .crop-confirm-bar {
  background-color: rgba(255, 255, 255, 0.96);
  border: 1px solid rgba(15, 23, 42, 0.14);
  box-shadow: 0 10px 28px rgba(15, 23, 42, 0.18);
}

.canvas-well {
  border-radius: 0;
}
.dark-theme .canvas-well { background-color: rgba(10, 11, 15, 0.65); }
.light-theme .canvas-well { background-color: rgba(236, 240, 246, 0.78); }

/* ==================== STATUS BAR & TOASTS ==================== */
.snipv-statusbar {
  padding: 6px 14px;
}
.dark-theme .snipv-statusbar {
  border-top: 1px solid rgba(255, 255, 255, 0.08);
}
.light-theme .snipv-statusbar {
  border-top: 1px solid rgba(15, 23, 42, 0.08);
}
.status-label { font-size: 11px; font-weight: 500; font-feature-settings: "tnum"; }
.dark-theme .status-label { color: rgba(156, 163, 175, 0.85); }
.light-theme .status-label { color: #64748B; }

.toast-pill {
  padding: 5px 14px;
  border-radius: 999px;
  background-color: rgba(37, 99, 235, 0.94);
  color: #ffffff;
  font-size: 12px;
  font-weight: 600;
  box-shadow: 0 6px 18px rgba(0, 0, 0, 0.35);
}

/* ==================== COLOR SWATCHES & POPOVERS ==================== */
.swatch-btn {
  min-width: 24px;
  min-height: 24px;
  padding: 0;
  border-radius: 999px;
  border: 2px solid rgba(128, 128, 128, 0.35);
  box-shadow: none;
}
.swatch-btn.active {
  border: 2px solid #ffffff;
  box-shadow: 0 0 0 2px #3B82F6;
}

.inline-text-box {
  border-radius: 10px;
  padding: 6px 8px;
}
.dark-theme .inline-text-box {
  background-color: rgba(20, 22, 29, 0.96);
  border: 1px solid rgba(96, 165, 250, 0.65);
  box-shadow: 0 10px 26px rgba(0, 0, 0, 0.55);
}
.light-theme .inline-text-box {
  background-color: rgba(255, 255, 255, 0.98);
  border: 1px solid rgba(37, 99, 235, 0.55);
  box-shadow: 0 10px 26px rgba(15, 23, 42, 0.22);
}

.pref-eyebrow {
  font-size: 10px;
  font-weight: 700;
  letter-spacing: 0.7px;
  margin: 4px 2px 3px;
}
.dark-theme .pref-eyebrow { color: rgba(156, 163, 175, 0.80); }
.light-theme .pref-eyebrow { color: #64748B; }
"#;

pub fn dynamic_css(settings: &SnipSettings, is_dark: bool) -> String {
    let op = settings.glass_opacity.clamp(0.55, 0.98);
    if is_dark {
        format!(
            ".dark-theme .snipv-frame.glass {{ background-color: rgba(16, 17, 22, {op:.3}); }}\n\
             .dark-theme .capture-pill.glass {{ background-color: rgba(18, 19, 25, 0.82); }}\n\
             tooltip, tooltip.background {{\n\
               background-color: rgba(28, 30, 38, 0.97);\n\
               border: 1px solid rgba(255, 255, 255, 0.16);\n\
               border-radius: 8px;\n\
               padding: 4px 9px;\n\
               box-shadow: 0 6px 18px rgba(0, 0, 0, 0.50);\n\
             }}\n\
             tooltip label {{ color: #F3F4F6; font-size: 11.5px; font-weight: 500; }}\n"
        )
    } else {
        let light_op = (op + 0.10).clamp(0.65, 0.98);
        format!(
            ".light-theme .snipv-frame.glass {{ background-color: rgba(250, 251, 253, {light_op:.3}); }}\n\
             .light-theme .capture-pill.glass {{ background-color: rgba(252, 252, 254, 0.88); }}\n\
             tooltip, tooltip.background {{\n\
               background-color: rgba(255, 255, 255, 0.98);\n\
               border: 1px solid rgba(15, 23, 42, 0.14);\n\
               border-radius: 8px;\n\
               padding: 4px 9px;\n\
               box-shadow: 0 6px 18px rgba(15, 23, 42, 0.18);\n\
             }}\n\
             tooltip label {{ color: #0F172A; font-size: 11.5px; font-weight: 500; }}\n"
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
