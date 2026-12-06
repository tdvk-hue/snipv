pub mod annotations;
pub mod document;
pub mod geometry;
pub mod interaction;
pub mod ocr;
pub mod pixel_ops;
pub mod recording;
pub mod settings;

pub use annotations::{
    Annotation, Color, HIGHLIGHTER_PALETTE, PEN_PALETTE, RectF, ToolKind,
};
pub use document::{DocSnapshot, SnipDocument};
pub use geometry::{
    CaptureMode, CropHandle, ViewportTransform, WindowRect, apply_crop_drag, arrow_head_len,
    clamp_safe, constrain_shift_line, constrain_shift_rect, fit_window_for_image,
    hit_test_crop_handle, hit_test_window,
};
pub use interaction::{
    DragState, EditorSession, PointerEventResult, annotation_matches_shape_tool, tool_edits_shapes,
};
pub use ocr::{OcrDocument, OcrWord, parse_tesseract_tsv, sample_ocr_document};
pub use pixel_ops::{
    RectI, RgbaBuffer, box_blur_region, crop_rgba, format_hex, freeform_mask_crop,
    pixelate_region, resample_rgba_lanczos3, sample_pixel,
};
pub use recording::{
    AudioTrack, CaptureKind, RecordArea, RecordingAudio, TrimRange, ffmpeg_gif_args,
    ffmpeg_mux_args, ffmpeg_mux_tracks, ffmpeg_trim_args, format_mmss, format_mmss_tenths,
    safe_ffmpeg_path, stage_rect_to_logical, unique_file_name,
};
pub use settings::{
    ARROW_SIZE_PRESETS, DEFAULT_ARROW_WIDTH, MAX_ARROW_WIDTH, MIN_ARROW_WIDTH, SnipSettings,
    ThemeMode,
};
