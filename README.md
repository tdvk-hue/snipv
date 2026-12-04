# SnipV

Windows 11 Snipping Tool experience for GNOME Wayland — written in Rust + GTK4, with frosted-glass design matching ClipV.

## Phase 1 (Current)
- Instant `Super+Shift+S` screen freeze capture overlay (Rectangle, Window, Fullscreen, Freeform + Delay timer)
- Crisp 4K @ 125% scaling support via thin GNOME Shell 50/51 bridge
- Immediate post-capture editor with Windows 11 crop semantics (crop replaces active image while keeping drawn lines intact, full Undo/Redo)
- Pen, Highlighter (multiply blend), Arrow, Line, Rectangle, Ellipse, Step Numbers, Text, Blur/Pixelate redaction, Stroke Eraser, Crop, Color Picker
- Seamless ClipV clipboard handoff
