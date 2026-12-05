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

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct SnipSettings {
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
    pub shape_fill_hex: Option<String>,
    pub highlighter_color_hex: String,
    pub highlighter_width: f64,
    pub blur_radius: u32,
    pub pixelate_block_size: u32,
    pub show_window_outline: bool,
    pub snip_border: bool,
    pub snip_border_color_hex: String,
    pub snip_border_width: u32,
    pub record_system_audio: bool,
    pub record_mic_audio: bool,
    pub video_save_dir: PathBuf,
}

impl Default for SnipSettings {
    fn default() -> Self {
        Self {
            theme: ThemeMode::Auto,
            glass_opacity: 0.78,
            auto_copy_on_capture: true,
            auto_copy_on_edit: true,
            auto_save: true,
            save_dir: default_pictures_dir(),
            last_capture_mode: CaptureMode::Rectangle,
            delay_secs: 0,
            pen_color_hex: "#EF4444".to_string(),
            pen_width: 4.0,
            shape_fill_hex: None,
            highlighter_color_hex: "#FFEB3B7A".to_string(),
            highlighter_width: 24.0,
            blur_radius: 14,
            pixelate_block_size: 16,
            show_window_outline: true,
            snip_border: false,
            snip_border_color_hex: "#3D7EF0".to_string(),
            snip_border_width: 2,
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

    pub fn load() -> Self {
        let path = Self::config_path();
        let Ok(raw) = std::fs::read_to_string(&path) else {
            return Self::default();
        };
        serde_json::from_str(&raw).unwrap_or_default()
    }

    pub fn save(&self) -> std::io::Result<()> {
        let path = Self::config_path();
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let json = serde_json::to_string_pretty(self)
            .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
        let tmp = path.with_extension("json.tmp");
        std::fs::write(&tmp, json)?;
        std::fs::rename(tmp, path)?;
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
