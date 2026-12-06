use serde::{Deserialize, Serialize};
use std::path::PathBuf;

use crate::annotations::Color;
use crate::geometry::CaptureMode;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ThemeMode {
    Auto,
    Dark,
    Light,
}

impl Default for ThemeMode {
    fn default() -> Self {
        Self::Auto
    }
}

pub const CURRENT_SETTINGS_VERSION: u32 = 2;

pub const DEFAULT_ARROW_WIDTH: f64 = 8.0;
pub const MIN_ARROW_WIDTH: f64 = 2.0;
pub const MAX_ARROW_WIDTH: f64 = 36.0;
pub const ARROW_SIZE_PRESETS: &[(&str, f64)] = &[
    ("Thin", 4.0),
    ("Medium", 8.0),
    ("Large", 14.0),
    ("Extra large", 22.0),
];

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct SnipSettings {
    #[serde(default)]
    pub settings_version: u32,
    pub theme: ThemeMode,
    pub glass_opacity: f64,
    pub auto_copy_on_capture: bool,
    pub auto_copy_on_edit: bool,
    pub auto_save: bool,
    pub save_dir: PathBuf,
    pub last_capture_mode: CaptureMode,
    pub delay_secs: u32,
    pub pen_color_hex: String,
    pub pen_width: f64,
    #[serde(default = "default_arrow_width")]
    pub arrow_width: f64,
    pub text_font_size: f64,
    pub text_pill_bg: bool,
    pub shape_fill_hex: Option<String>,
    pub highlighter_color_hex: String,
    pub highlighter_width: f64,
    #[serde(default = "default_true")]
    pub highlighter_straight: bool,
    pub blur_radius: u32,
    pub pixelate_block_size: u32,
    pub show_window_outline: bool,
    pub snip_border: bool,
    pub snip_border_color_hex: String,
    pub snip_border_width: u32,
    pub freeze_on_capture: bool,
    // Kept for backwards-compatible JSON deserialization; live capture mode and recording
    // audio toggles live in the extension's GSettings schema (`org.gnome.shell.extensions.snipv`).
    pub record_system_audio: bool,
    pub record_mic_audio: bool,
    pub video_save_dir: PathBuf,
}

impl Default for SnipSettings {
    fn default() -> Self {
        Self {
            settings_version: CURRENT_SETTINGS_VERSION,
            theme: ThemeMode::Auto,
            glass_opacity: 0.78,
            auto_copy_on_capture: true,
            auto_copy_on_edit: false,
            auto_save: true,
            save_dir: default_pictures_dir(),
            last_capture_mode: CaptureMode::Rectangle,
            delay_secs: 0,
            pen_color_hex: "#EF4444".to_string(),
            pen_width: 4.0,
            arrow_width: DEFAULT_ARROW_WIDTH,
            text_font_size: 24.0,
            text_pill_bg: false,
            shape_fill_hex: None,
            highlighter_color_hex: "#FFEB3B7A".to_string(),
            highlighter_width: 24.0,
            highlighter_straight: true,
            blur_radius: 14,
            pixelate_block_size: 16,
            show_window_outline: true,
            snip_border: false,
            snip_border_color_hex: "#3D7EF0".to_string(),
            snip_border_width: 2,
            freeze_on_capture: false,
            record_system_audio: true,
            record_mic_audio: false,
            video_save_dir: default_videos_dir(),
        }
    }
}

impl SnipSettings {
    pub fn config_path() -> PathBuf {
        let base = std::env::var_os("XDG_CONFIG_HOME")
            .map(PathBuf::from)
            .unwrap_or_else(|| {
                let home = std::env::var_os("HOME")
                    .map(PathBuf::from)
                    .unwrap_or_else(|| PathBuf::from("/tmp"));
                home.join(".config")
            });
        base.join("snipv").join("settings.json")
    }

    pub fn migrate_if_needed(&mut self) -> bool {
        if self.settings_version < CURRENT_SETTINGS_VERSION {
            // Stop filling clipboard history on every stroke for existing installs too.
            self.auto_copy_on_edit = false;
            self.settings_version = CURRENT_SETTINGS_VERSION;
            true
        } else {
            false
        }
    }

    fn clamp_fields(&mut self) {
        self.glass_opacity = if self.glass_opacity.is_finite() {
            self.glass_opacity.clamp(0.45, 0.98)
        } else {
            0.78
        };
        self.pen_width = if self.pen_width.is_finite() {
            self.pen_width.clamp(1.0, 64.0)
        } else {
            4.0
        };
        self.arrow_width = if self.arrow_width.is_finite() {
            self.arrow_width.clamp(MIN_ARROW_WIDTH, MAX_ARROW_WIDTH)
        } else {
            DEFAULT_ARROW_WIDTH
        };
        self.text_font_size = if self.text_font_size.is_finite() {
            self.text_font_size.clamp(10.0, 96.0)
        } else {
            24.0
        };
        self.highlighter_width = if self.highlighter_width.is_finite() {
            self.highlighter_width.clamp(2.0, 96.0)
        } else {
            24.0
        };
        self.blur_radius = self.blur_radius.clamp(2, 64);
        self.pixelate_block_size = self.pixelate_block_size.clamp(2, 128);
        self.snip_border_width = self.snip_border_width.clamp(1, 32);
        self.delay_secs = self.delay_secs.min(60);
        if self.save_dir.as_os_str().is_empty() {
            self.save_dir = default_pictures_dir();
        }
        if self.video_save_dir.as_os_str().is_empty() {
            self.video_save_dir = default_videos_dir();
        }
    }

    pub fn load() -> Self {
        let path = Self::config_path();
        let Ok(raw) = std::fs::read_to_string(&path) else {
            return Self::default();
        };
        let mut s: Self = serde_json::from_str(&raw).unwrap_or_default();
        let migrated = s.migrate_if_needed();
        s.clamp_fields();
        if migrated {
            let _ = s.save();
        }
        s
    }

    pub fn save(&self) -> std::io::Result<()> {
        let path = Self::config_path();
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let json = serde_json::to_string_pretty(self)
            .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let tmp = path.with_file_name(format!("settings.{}.{nanos}.tmp", std::process::id()));
        if let Err(e) = std::fs::write(&tmp, json) {
            let _ = std::fs::remove_file(&tmp);
            return Err(e);
        }
        if let Err(e) = std::fs::rename(&tmp, &path) {
            let _ = std::fs::remove_file(&tmp);
            return Err(e);
        }
        Ok(())
    }

    pub fn pen_color(&self) -> Color {
        Color::from_hex(&self.pen_color_hex)
            .unwrap_or(Color::rgb(0.937, 0.267, 0.267))
    }

    pub fn shape_fill(&self) -> Option<Color> {
        self.shape_fill_hex.as_deref().and_then(Color::from_hex)
    }

    pub fn border_color(&self) -> Color {
        Color::from_hex(&self.snip_border_color_hex)
            .unwrap_or(Color::rgb(0.239, 0.494, 0.941))
    }

    pub fn highlighter_color(&self) -> Color {
        Color::from_hex(&self.highlighter_color_hex)
            .unwrap_or(Color::rgba(1.0, 0.92, 0.23, 0.48))
    }
}

fn default_true() -> bool {
    true
}

fn default_arrow_width() -> f64 {
    DEFAULT_ARROW_WIDTH
}

fn default_pictures_dir() -> PathBuf {
    if let Some(xdg) = std::env::var_os("XDG_PICTURES_DIR") {
        return PathBuf::from(xdg).join("Screenshots");
    }
    let home = std::env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("/tmp"));
    home.join("Pictures").join("Screenshots")
}

fn default_videos_dir() -> PathBuf {
    if let Some(xdg) = std::env::var_os("XDG_VIDEOS_DIR") {
        return PathBuf::from(xdg).join("Screencasts");
    }
    let home = std::env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("/tmp"));
    home.join("Videos").join("Screencasts")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn freeze_on_capture_defaults_false_and_round_trips() {
        assert!(!SnipSettings::default().freeze_on_capture);

        let empty: SnipSettings = serde_json::from_str("{}").unwrap();
        assert!(!empty.freeze_on_capture);

        let frozen: SnipSettings = serde_json::from_str(r#"{"freeze_on_capture":true}"#).unwrap();
        assert!(frozen.freeze_on_capture);
    }

    #[test]
    fn auto_copy_on_edit_defaults_false_and_migrates_legacy_configs() {
        let def = SnipSettings::default();
        assert_eq!(def.settings_version, CURRENT_SETTINGS_VERSION);
        assert!(!def.auto_copy_on_edit);

        let mut legacy: SnipSettings = serde_json::from_str(r#"{"auto_copy_on_edit":true}"#).unwrap();
        assert_eq!(legacy.settings_version, 0);
        assert!(legacy.auto_copy_on_edit);
        assert!(legacy.migrate_if_needed());
        assert_eq!(legacy.settings_version, CURRENT_SETTINGS_VERSION);
        assert!(!legacy.auto_copy_on_edit);

        let mut v2_on: SnipSettings =
            serde_json::from_str(r#"{"settings_version":2,"auto_copy_on_edit":true}"#).unwrap();
        assert!(!v2_on.migrate_if_needed());
        assert!(v2_on.auto_copy_on_edit);
    }

    #[test]
    fn arrow_width_defaults_round_trips_and_clamps() {
        let def = SnipSettings::default();
        assert_eq!(def.arrow_width, DEFAULT_ARROW_WIDTH);
        assert_eq!(def.arrow_width, 8.0);

        let empty: SnipSettings = serde_json::from_str("{}").unwrap();
        assert_eq!(empty.arrow_width, 8.0);

        let mut custom = empty.clone();
        custom.arrow_width = 22.0;
        let json = serde_json::to_string(&custom).unwrap();
        let parsed: SnipSettings = serde_json::from_str(&json).unwrap();
        assert_eq!(parsed.arrow_width, 22.0);

        let mut too_small = empty.clone();
        too_small.arrow_width = 0.25;
        too_small.clamp_fields();
        assert_eq!(too_small.arrow_width, MIN_ARROW_WIDTH);

        let mut too_large = empty.clone();
        too_large.arrow_width = 999.0;
        too_large.clamp_fields();
        assert_eq!(too_large.arrow_width, MAX_ARROW_WIDTH);

        let mut nan = empty;
        nan.arrow_width = f64::NAN;
        nan.clamp_fields();
        assert_eq!(nan.arrow_width, DEFAULT_ARROW_WIDTH);
    }
}
