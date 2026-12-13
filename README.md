# Snippit

Windows 11 Snipping Tool for GNOME on Wayland — same workflow, only better. Rust + GTK4.

![Editor with arrows, numbered steps, a box, highlighter, text and a blurred area](docs/screenshots/editor-drawing-tools.png)

- **Win + Shift + S** freezes the screen and floats a capture bar above everything, the way
  GNOME's own screenshot tool does (no window opens): pick a Rectangle, Window, Full screen
  or Freeform area.
- The snip opens in the editor, is copied to the clipboard and saved to `Pictures/Screenshots`.
- Mark it up: pen, highlighter, eraser, arrows / lines / boxes / ovals / numbered steps, text,
  blur or pixelate private details, crop, colour picker. Shapes can be adjusted afterwards.
- Everything can be undone (Ctrl+Z), including a crop: the full picture comes back with all
  its drawings.
- **Win + Shift + R** records the screen (an area or all of it) with the PC's sound; the same
  key stops it. Trim the recording, save it, or turn it into a GIF.
- Copy (Ctrl+C), save (Ctrl+S), open a picture (Ctrl+O), print (Ctrl+P), share.
- Text actions: copy text out of a picture and hide e-mail addresses and phone numbers
  (needs `tesseract`).
- Dark and light, following the system.

| | |
|---|---|
| ![Capture bar over the frozen screen](docs/screenshots/capture-bar.png) | ![Cropping with handles; Cancel and Crop in the bottom bar](docs/screenshots/crop.png) |
| Pick what to capture | Crop, then keep working on the cropped picture |
| ![Shapes menu with colour, thickness and fill, light mode](docs/screenshots/shapes-menu-light.png) | ![Trimming a screen recording](docs/screenshots/video-trim.png) |
| Shapes, colour, thickness and fill | Trim a recording by dragging the two ends |

![Floating recording bar with timer, audio status, Stop and Discard](docs/screenshots/recording-bar.png)
*Floating recording bar kept outside the recorded area (Win + Shift + R starts and stops).*

Install: `./install.sh`. Remove: `./uninstall.sh`. The same installer works on both desktops
and picks the right variant itself:

- **GNOME** (Wayland): the capture screen is a GNOME Shell layer. Log out and in once after installing.
- **Hyprland / Omarchy**: the capture screen is Omarchy's own area picker (drag an area, click a
  window, or click the bar for the whole screen), recording uses `gpu-screen-recorder`, and the
  editor floats and steps aside when another window is clicked. See `hyprland/`.

How it is built, the rules for changing it, how it is tested without touching the real screen,
and what is still missing compared with Windows: [`docs/ARCHITECTURE.md`](docs/ARCHITECTURE.md).

The pictures above are taken by the project's own test tool (`tools/headless`), which drives
the real app with real mouse and keyboard input inside an invisible GNOME session.
