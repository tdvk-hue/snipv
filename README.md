# SnipV

Windows 11 Snipping Tool for GNOME on Wayland — same workflow, only better. Rust + GTK4.

- **Win + Shift + S** freezes the screen: pick a Rectangle, Window, Full screen or Freeform area.
- The snip opens in the editor, is copied to the clipboard and saved to `Pictures/Screenshots`.
- Mark it up: pen, highlighter, eraser, arrows / lines / boxes / ovals / numbered steps, text,
  blur or pixelate private details, crop, colour picker. Everything can be undone (Ctrl+Z).
- Copy (Ctrl+C), save (Ctrl+S), open a picture (Ctrl+O), print (Ctrl+P).

Install: `./install.sh` (then log out and in once). Remove: `./uninstall.sh`.

How it is built, the rules for changing it, and what is still missing compared with Windows:
[`docs/ARCHITECTURE.md`](docs/ARCHITECTURE.md).
