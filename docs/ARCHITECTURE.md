# Snippit — how it is built, and where it stands against Windows

_App name shown to Thomas: **Snippit** (formerly SnipV; folder, Rust packages, and internal IDs stay `snipv`)._

Read this before changing anything. It is the shared map for every AI model working here.
Keep it current: when you add a feature or change a behaviour, update the matching line.

## The goal (Thomas's words, condensed)
A Windows 11 Snipping Tool for his Linux PCs: **every feature of the Windows one as a minimum,
the same workflow and behaviour, only better.** Simple, friendly, no bugs. He uses it to mark
things up for other people, so the drawing tools and undo matter most. As much Rust as
reasonably possible.

## Pieces

| Piece | Where | What it does |
|---|---|---|
| `snipv-core` | `crates/snipv-core` | Pure Rust, no UI. Pixels (crop, blur, pixelate, freeform mask), drawing items (`Annotation`), document + undo/redo (`SnipDocument`), pure-Rust pointer/crop/undo state machine (`interaction.rs` / `EditorSession`), OCR TSV + sensitive-data detection (`ocr.rs`), recording geometry/trim/ffmpeg builders (`recording.rs`), geometry (crop handles, Shift snapping, viewport), settings. Fully unit-tested; put logic here whenever it does not need GTK. |
| `snipv-ui` | `crates/snipv-ui` | Rust + GTK4 app (`snipv`). Capture screen, editor, video review, rendering, D-Bus calls. |
| Shell bridge | `extension/snipv@thomasdavik` | The only JavaScript, because GNOME Shell extensions must be JS. Hotkeys (`Win+Shift+S` and `Win+Shift+R`), silent screen grab, window list, glass blur, clipboard. Keep it thin; never move app logic here. |

### `snipv-ui` files
- `main.rs` — start-up, single-instance handling, `start_capture(use_delay, kind)`, `--capture-video`, and the headless `--render-preview` screenshot mode.
- `capture_overlay.rs` — the frozen full-screen capture screen with Photo/Video switch, mode bar (Rectangle · Window · Full screen · Freeform), and System Audio / Microphone toggles.
- `recorder.rs` — 4K screen recording controller (`org.gnome.Shell.Screencast` D-Bus + `pw-record` PipeWire audio + `ffmpeg` muxing), frosted-glass floating Recording Bar, and `VideoReviewBox` (`gtk::Video`, trim sliders, Save trimmed MP4, Export GIF, Copy video link, Show in folder, Share).
- `editor_window.rs` — the editor: toolbar, photo/video `gtk::Stack`, menus, shortcuts, undo/redo policy (`step_history`), copy/save/open/share/print, Text actions OCR overlay, toasts, status bar.
- `canvas.rs` — the drawing area: delegates pointer/drag/crop/undo to `EditorSession`, renders annotations/selection handles/crop frame/live OCR word highlights cleanly without holding `RefCell` borrows across GTK calls.
- `render.rs` — turns a document into pixels (screen, clipboard, file, print, optional snip border) and loads pictures.
- `icons.rs` — Snippit's own icon set, drawn with Cairo.
- `theme.rs` — all CSS and the dark/light colour tokens.
- `shell.rs` — D-Bus client for the Shell bridge and `org.gnome.Shell.Screencast`, clipboard fallback (`wl-copy`), glass tracker.

## Behaviour rules (do not regress these)

**Undo / redo** (`SnipDocument` + `EditorWindow::step_history`)
- One user action = one undo step. A whole drag (move, reshape) is one step, recorded only when something really changed; a plain click adds none.
- Crop makes the cropped area the working picture. Ctrl+Z restores the full picture with everything drawn on it and re-fits the view; redo crops again.
- While choosing a crop: first Ctrl+Z resets the crop frame; if the frame is untouched it leaves crop mode and undoes the previous action.
- Ctrl+Z is ignored mid-stroke. Never while typing in the text box (the box has its own undo).
- Undo snapshots share the screenshot pixels (`Arc<RgbaBuffer>`); only a crop stores new pixels. Do not go back to copying the picture per step (a 4K capture is 33 MB).
- Delete/Backspace only removes the selected item when the selection is visible.

**Capture**
- Hotkey = instant, never delayed. The delay (next to New) applies only to the New button.
- A new snip is copied and saved to Screenshots automatically (both can be turned off under ⋯).
- If the screen cannot be grabbed (bridge not loaded yet), show the notice picture or keep the current picture. Never show, copy or save a fake screenshot.

**Drawing**
- Pen colour + thickness are shared by pen, shapes and text; the Pen and Shapes menus edit the same values and stay in sync (`InkShared`).
- Shapes, blur and pixelate areas get grab-handles right after drawing; grabbing a handle adjusts instead of drawing a new shape.
- Shift: straight pen/highlighter stroke, 15° steps for lines/arrows, square/circle for boxes/ovals.
- Clicking the active tool again opens its options (as in Windows).

**Sharpness and speed**
- 100 % zoom means one screenshot pixel = one physical pixel, also at 125 % display scaling (`CanvasState::viewport`).
- The screenshot with blur/pixelate applied is cached (`CanvasState::baked`); only the area being dragged is recomputed live. Never re-process the whole picture per mouse move.

## Design rules
- Icons come from `icons.rs` only. No emoji, no Unicode symbols, no theme icons in buttons. New icon = new `Icon` variant drawn on the 20 × 20 grid, 1.5 stroke, round caps.
- Colours come from the `--sv-*` tokens at the top of `theme.rs`. No hard-coded colours in widgets; every token has a dark and a light value.
- One top bar: the toolbar is the title bar (drag to move). Left: New + delay. Centre: tools in Windows order (pen, highlighter, eraser, shapes, … crop) then undo/redo. Right: Copy, Save, ⋯, close.
- Buttons are icon-only with a tooltip that names the shortcut. Text only where the action is the main one (New, Copy, Crop, Cancel).
- The bottom bar shows: picture size · one plain sentence about the active tool · zoom. No shortcut lists there (they live under ⋯).
- Wording is plain and friendly, sentence case, no jargon ("picture", not "buffer"; "Crop", not "Apply crop operation").
- Destructive actions say how to get back ("Ctrl+Z brings it back").

## Checking your work (never on the live TV)
```
cargo test --workspace --offline
cargo build --release --offline
GTK_A11Y=none dbus-run-session -- bash -c '
  mutter --headless --virtual-monitor 1920x1080 --wayland-display snipv-test &
  sleep 2.5; export WAYLAND_DISPLAY=snipv-test
  target/release/snipv --render-preview /tmp/out.png --dark                  # editor
  target/release/snipv --render-preview /tmp/out.png --light --crop          # crop mode
  target/release/snipv --render-preview /tmp/out.png --dark --overlay        # photo capture screen
  target/release/snipv --render-preview /tmp/out.png --dark --video-overlay  # video capture screen
  target/release/snipv --render-preview /tmp/out.png --dark --recording-bar  # floating rec bar
  target/release/snipv --render-preview /tmp/out.png --dark --text-actions   # OCR overlay + bar
  target/release/snipv --render-preview /tmp/out.png --dark --tool a --menu shapes
'
```
`--menu` takes `pen | highlighter | shapes | hide | eraser | more`; `--tool` takes `v | a | h | b | t`.
Look at the PNG after every visual change. All pointer, drag, handle, crop, and undo state transitions belong in `snipv-core::EditorSession` with unit tests (`tests/pointer_tests.rs`) since real mouse events cannot be driven headlessly without compositor input injection.

## Windows 11 Snipping Tool parity

| Windows feature | State | Notes |
|---|---|---|
| Win+Shift+S freezes the screen, pick an area | Done | Needs the Shell bridge (one log-out/log-in after install) |
| Rectangle / Window / Full screen / Freeform | Done | |
| Delay 3 / 5 / 10 s | Done | Next to New |
| Auto-copy, auto-save to Screenshots | Done | |
| Pen, highlighter, eraser, erase all | Done | |
| Shapes: line, arrow, rectangle, oval | Done | Adjustable stroke, thickness, fill colour (none or palette), and drag handles |
| Crop, undo / redo, zoom | Done | Single-step eraser drags, edge-grab crop frame, view re-fits cleanly on undo |
| Copy, Save as, Open file, Print | Done | Off-thread PNG encoding when live-copy updates on edits |
| Share | Done | Under ⋯ via portal app chooser (`FileLauncher`) and in Video review |
| Dark / light / system theme | Done | |
| Text actions (copy text from picture, quick redact) | Done | Drag/click word selection, Copy selected/all, Quick redact (email/phone) via `tesseract`; shows friendly 1-line install bar if `tesseract` is missing (`sudo dnf install tesseract tesseract-langpack-nor`) |
| Screen recording, trim, GIF export | Done | `Win+Shift+R` or Video toggle; `org.gnome.Shell.Screencast` + `pw-record` (system/mic) + `ffmpeg` mux/trim/GIF (awaiting live test after log-out/log-in) |
| Ruler / protractor | Covered differently | Shift gives straight strokes |
| Notification after a snip | Covered differently | The editor opens directly |
| Border on every snip (setting) | Done | Under ⋯ -> "Add a border to every snip" (live canvas + copy/save export) |
| Emoji / stickers, "draw and hold" shape snapping | **Not done** | |

**Beyond Windows already:** blur and pixelate, numbered steps, editable text labels (click-away commit & double-click re-edit), colour picker,
Shift-straight ink, single-letter tool keys, select/move/reshape anything afterwards,
pen-tip pointer in true size and colour.

## Known gaps / ideas
- Real mouse/keyboard interaction on the live GNOME Wayland compositor and live 4K Screencast + PipeWire audio sync have not been exercised on screen yet (waiting on one log-out/log-in on Stue-PC).
- Moving or resizing a blur area re-processes the whole picture each step (fine at 1080p, heavier at 4K).
- Text labels remain single-line (multi-line text boxes are not supported yet).
- Multi-monitor capture is untested (Stue-PC has one screen).
