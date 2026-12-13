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
| `snipv-ui` | `crates/snipv-ui` | Rust + GTK4 app (`snipv`). Editor, video review, rendering, D-Bus calls. |
| Shell bridge | `extension/snipv@thomasdavik` | The only JavaScript, because GNOME Shell extensions must be JS. Hotkeys (`Win+Shift+S` and `Win+Shift+R`), **the capture screen itself (`overlay.js` + `stylesheet.css`)**, glass blur, clipboard, and placing the recording bar. It holds exactly what only the compositor can do; what happens with a snip or recording is the Rust app's job. Never move app logic here. Note: on Wayland a window is announced before it has an app id or title, so the bridge identifies windows when those arrive (`_trackWindow`). |
| Hyprland / Omarchy variant | `hyprland/` | Same app, same branch. On Hyprland there is no Shell bridge: `shell.rs` (`on_hyprland()`) starts `snipv-hypr-capture` (Omarchy's area picker, hands back with `--shell-snip` / `--shell-record` / `--shell-cancel` like the bridge), grabs the full screen with `grim` and records with `gpu-screen-recorder`. `snipv.lua` holds the window rules, shortcuts and the click-away (`snipv --tuck-away` hides the editor, keeping the picture). `./install.sh` picks this variant by itself. Not there yet: capture bar with Window / Freeform modes and sound toggles, frosted glass, parking the recording bar outside the recorded area. |
| Test tool | `tools/headless` | Invisible GNOME Shell + real pointer/keyboard driver that aims by name + scenarios. See "Checking your work". |
| README pictures | `docs/screenshots` | The only PNGs in Git (`.gitignore` exception). Taken by the test tool; refresh them from `_work/headless/` after a visible change. |
| App icon | `assets/icons/local.snipv.ui.svg` | Custom scalable vector app icon (layered light tile, rounded red-orange dashed frame, metallic scissor blades, sky-blue handles), installed to `hicolor/scalable/apps/` via `install.sh`. |

### `snipv-ui` files
- `main.rs` — start-up, single-instance handling (plain launch opens the compact Windows-style Home window; `--capture` / hotkey captures straight away), `start_capture(use_delay, kind, explicit_mode)`, `--open` (pictures and videos), `--capture-video`, `--home`, and headless `--render-preview`.
- (The capture screen is **not** in the app: see `extension/.../overlay.js` and the "Capture" rules below.)
- `recorder.rs` — screen recording controller (`org.gnome.Shell.Screencast` D-Bus + `pw-record` PipeWire audio + `ffmpeg` muxing), the floating recording bar, and `VideoReviewBox` (`gtk::Video`, one trim track with two handles, Save trimmed copy, Save as GIF, Copy, Show in folder, Share).
- `editor_window.rs` — slim Windows-style title bar (`AppLogo` + Min/Max/Close), custom `ResponsiveBar` widget (self-measuring 4-tier overflow down to `480 px` with `»` menu), Windows-ordered toolbar (`+ New`, Photo/Video toggle, Capture Area `▾`, Timer `▾`; Pen/Highlighter/Eraser/Shapes | Select/Text/Hide | Crop/Picker/Text Actions | Undo/Redo; floppy-disk Save, Copy, `...`), floating Shapes sub-toolbar, Home/Photo/Video `gtk::Stack` (`hhomogeneous = false`), shortcuts, undo/redo (`step_history`), copy/save/open/share/print, OCR overlay, toasts, and status bar.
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

**Capture** (`extension/snipv@thomasdavik/overlay.js`)
- **The capture screen is a layer of the Shell, never a window.** It sits in `Main.layoutManager.screenshotUIGroup` above everything (top bar, menus, full-screen apps) without a window opening, animating in, taking focus or showing up in Alt+Tab.
- **Live screen by default + Freeze setting & toggle:** Photo capture leaves the screen live behind the overlay while picking an area and snaps the stage cleanly on release (videos and animations keep moving). Users who prefer an immediately frozen screen can tick **"Freeze the screen while picking an area"** under `...` (`freeze_on_capture` in `~/.config/snipv/settings.json`, read by both `main.rs` and `overlay.js` so `Win+Shift+S` and `+ New` behave identically). A **Freeze (`||`)** button and **`Space`** shortcut on the Photo capture bar toggle live vs. frozen on the spot, and delayed snips (`3s`/`5s`/`10s`) automatically freeze when the timer fires so hover/right-click menus are caught cleanly.
- **Zero ghosting:** `+ New` calls `ed.hide_for_capture()` (clears glass synchronously via `set_glass_sync(&[])` and sets window opacity `0.0`), waits `45 ms` so Wayland commits a 100%-transparent buffer before `set_visible(false)`, and starts capture at `220 ms`; `overlay.js` clears glass, strips transitions (`viaApp`, `is_hidden()`, or `Main.wm._destroying`), and hides any `local.snipv.ui` actors (`_hideSnippitActors`) before snapping, excluding Snippit from Window mode (`_collectWindows`). On video start, `record_from_shell` hides any open editor window via GTK cleanly before starting `org.gnome.Shell.Screencast`. `ExtensionVersion` (`= 2`) warns with a one-time toast if an older extension is still loaded in Shell memory before log-out/in.
- The hotkeys (`Win+Shift+S` for photo, `Win+Shift+R` for video start/stop) act directly in the Shell with no round trip through the app. The app asks for the layer (`BeginCapture` on the bridge) from its New button, and cancels any pending delayed countdown if another capture event arrives first.
- The layer sits cleanly below GNOME's top bar (`wa.y + 14` on normal desktop, `mon.y + 14` over fullscreen apps), hides (rather than leaving transparent) while dragging, shows plain-English hover labels for icon-only buttons, and cancels cleanly on `Esc`, close click, session-mode lock/transition, or monitor hotplug.
- When the resident app is running (`local.snipv.ui`), the layer delivers results directly via `org.gtk.Actions` (`shell-snip`, `shell-record`, `shell-cancel`, `stop-recording`), falling back to CLI args (`--shell-snip [--shell-polygon]`, `--shell-record`, `--shell-cancel`) if not yet running. Coordinates are logical pixels; physical cut-outs are edge-rounded and clamped to the stage texture bounds so fractional scaling (e.g. `125 %` at 4K) never overflows or blurs.
- Shell API facts learned the hard way (GNOME 51): `Main.pushModal` returns a grab with no `get_seat_state`; the pointer shape is set with `actor.set_cursor_type(Clutter.CursorType.…)`, not on the display; stopping a press/release event on a parent cancels its `St.Button` children's `clicked` (filter by `stage.get_event_actor(ev)` instead); a `BindConstraint` size is not applied until the next layout, so use `global.stage.width/height`; an `async` handler's failure only logs "Unhandled promise rejection", so wrap it and always release the layer.
- Last capture mode and the sound toggles live in the extension's GSettings (`capture-mode`, `record-system-audio`, `record-mic`).
- Hotkey = instant, never delayed. The delay (next to New) applies only to the New button.
- A new snip is copied and saved to Screenshots automatically (both can be turned off under ⋯). `auto_copy_on_edit` defaults to `false` (migrated once at `settings_version = 2`) so editing does not spam clipboard history; Copy / `Ctrl+C` copies the finished result.
- If the screen cannot be grabbed (bridge not loaded yet), show the notice picture or keep the current picture. Never show, copy or save a fake screenshot.

**Drawing**
- Pen colour + thickness are shared by pen, shapes and text; the Pen and Shapes menus edit the same values and stay in sync (`InkShared`). Arrows keep their own dedicated size (`arrow_width`, default `8 px`, `2–36 px`) editable via the Arrow split button `▾` dropdown in the Shapes sub-toolbar (4 visual presets + continuous slider).
- Shapes, blur and pixelate areas get grab-handles right after drawing; grabbing a handle adjusts instead of drawing a new shape, and clicking elsewhere without dragging (or pressing Enter / Esc) finishes adjusting and hides the handles.
- Highlighter defaults to straight lines (`highlighter_straight = true`): drags snap cleanly flat within ±12° horizontal/vertical so highlighting text never wobbles (`constrain_straight_highlighter`); the Highlighter `▾` menu toggles between `Straight lines` and freehand (`Shift` always draws a straight 15°-snapped line).
- Shift: straight pen/highlighter stroke, 15° steps for lines/arrows, square/circle for boxes/ovals.
- Clicking the active tool again opens its options (as in Windows).

**Text labels**
- Active / dormant text layers (`canvas.rs`, `render.rs`): clicking empty canvas with the Text tool opens an active layer directly on the picture (thin accent-blue frame with a top move grip and 4 corner resize handles, blinking Cairo caret, invisible `gtk::TextView` for keystrokes/IM/paste). Dragging the border or top grip moves the layer in place; dragging any corner smoothly scales font size (`12–96 px`). Clicking inside sets the caret at the exact clicked character, dragging selects characters, double-click selects a word, triple-click selects all, and `Shift+Enter` adds a line.
- Clicking outside the box or pressing `Enter` lays the layer dormant (commits text + position + style in one undo step and hides the frame completely) while arming that clicked spot (`pending_text_pt`) so typing immediately starts a new text box there without accidentally firing single-letter tool shortcuts (e.g. `e`, `h`, `l`); `Esc` cancels an active edit or leaves the Text tool cleanly (`active_text.is_some()` always routes keys into Text input).
- Text defaults to clean box-free bold ink with a subtle contrast shadow (`text_pill_bg = false`, `text_font_size = 24.0`). The arrow next to `T` opens `Text colour, size and style` (synced live with active text) for colour swatches, `Text size` (`12–96 px`), and an optional `Background badge` toggle.
- Select tool: single-click selects a dormant layer (shows the resize frame + 4 corners to move/resize or `Delete`), double-click wakes it into active text editing.

**Screen recording** (`recorder.rs`, `shell.rs`, bridge)
- Win+Shift+R starts; Win+Shift+R again stops and saves. The same key, always.
- The recording bar never reacts to the keyboard (it can hold focus; Enter/Esc typed for the app being recorded must not stop or discard). Discard takes two clicks. If the bar is closed by the system the recording is saved, never thrown away.
- The bridge keeps the bar on top, on every workspace, parked just outside the recorded area (below, else above; bottom-centre for whole-screen), and hands keyboard focus back to the user's window.
- Sound: `pw-record -P '{ stream.capture.sink = true }'` for the PC's sound (PipeWire has no `.monitor` targets), plain `pw-record` for the microphone. Each track is shifted by its measured start delay when muxing (`AudioTrack`). Recorders are started through `setpriv --pdeathsig INT` so they die with the app. The bar only shows a sound source while its recorder is really alive.
- `org.gnome.Shell.Screencast` takes its options as `a{sv}`; build that tuple by hand (`Variant::tuple_from_iter`), `(…, opts).to_variant()` sends `v` and GNOME rejects it.
- Exports (trimmed copy, GIF) never overwrite an earlier file (`unique_file_name`).
- While a video is showing, picture-only shortcuts and actions do nothing to the hidden picture (`EditorWindow::is_video`). Space plays/pauses, Ctrl+C copies the video file. Play previews exactly the trimmed part.
- A failure is always shown to the user (toast, or a desktop notification when no window is up), never only printed.
- The trim bar is locked ("Reading the video…", no handles, no export) until the video's real length is known. The length is read in the background (`ffprobe`), with the player's own value as fallback; if the file is empty or unreadable, it shows `"This video could not be opened"` and keeps export locked instead of hanging or trimming against a guessed length.

**Quick redact** (`ocr.rs`)
- When unsure, hide it: wrongly hiding something is harmless, missing a phone number is not. Dates (`05.12.2026`, `2026-12-05`) and real IP addresses are left alone, but four dotted pairs (`22.33.44.55`) are a phone number. `ocr_tests.rs` lists the formats that must be caught and those that must not.

**What a headless screenshot cannot tell you**
- A still picture of a full-screen window showing a screenshot is identical to a real overlay. Whether something is a window, animates in, steals focus or appears in Alt+Tab is invisible in stills. Check that kind of thing by asking the Shell (`windows()` in `drv.py`: `scenario_capture_layer.py` asserts no window is created) and by reasoning about how it would feel on a real screen.

**Never panic** (the release build aborts on panic)
- `clamp(min, max)` panics when `min > max`. With sizes that depend on the picture or a drag, use `snipv_core::clamp_safe` or `.max().min()`. (A 1–25 px arrow used to kill the app this way.)
- Drop every `RefCell` borrow of the canvas state before calling a callback or a GTK method that can re-enter.

**The picture fills the window, and the window hugs the picture** (`CanvasState::viewport`, `EditorWindow::size_window_for_image`, `fit_window_for_image`)
- **Edge-to-edge canvas (`CANVAS_PADDING = 0.0`):** Pictures stretch flush to the canvas edges with no forced dark gutter or 1 px hairline border (the optional `snip_border` setting still draws when toggled ON; crop borders/handles stay inset/clamped so handles remain unclipped at `0.0` padding). Every picture is shown as large as the window allows: big ones shrink to fit, small ones are enlarged (up to 4×). A crop is treated exactly like a fresh snip of that size, so right after cropping the UI looks as if the crop had been the original screenshot.
- The editor window resizes itself to hug the picture (down to the toolbar's minimum width and a compact 300 px height): always for a new picture (snip, opened file), and on crop / crop undo / crop redo **unless the user has resized the window by hand**. A size the user chose is theirs: it is kept and the picture simply fills it; the next new snip hugs again. (`user_resized_window` compares the window with the size we last asked for and the size it then really got.)
- The window is never resized while maximized, full-screen or snapped to a side.
- A video always gets a roomy window (`EDITOR_W × EDITOR_H`), whatever picture was open before.
- A window grows from its top-left corner, so near the right or bottom edge it would end up partly off-screen when a crop is undone. The bridge slides it back in (`_watchOnScreen`), but only if it was fully on screen before; a window the user parked half off-screen is left alone.
- Nothing may float over the picture's edges while cropping: Cancel / Crop sit in the bottom bar in place of the hint. (Floating over the canvas they covered the bottom-middle crop handle once the window hugged the picture, and a grab for that handle pressed Cancel.)
- Undoing a crop (Ctrl+Z) shows the full picture filling the window again; redo (Ctrl+Y) shows the crop filling again. Back and forth as often as wanted; the view and window size adapt every time.
- If filling would land within 8 % of true size, it is shown at exactly 100 % (sharp beats a hair bigger).
- The zoom number (or Ctrl+0) switches between "fill" and true size. Copy and save always use the true-size picture.

**Sharpness and speed**
- **Per frame, never do work proportional to the full image size. Anything that depends on the full image is cached and rebuilt only when its inputs change.**
- **Hover never repaints the whole canvas.** The pen tip and ColorPicker loupe render in their own small `hover_widget` overlay (`EditorCanvas`), never calling `da.queue_draw()`.
- Custom GSK widget (`CanvasView` implementing `WidgetImpl::snapshot`): uploads `baked` as a GPU `gdk::Texture` (`ScalingFilter::Trilinear`, or `Nearest` past 4×), draws drop shadows with GPU `append_outset_shadow`, skips the checkerboard under opaque screenshots (using GPU `push_repeat` when transparent), caches committed annotations into GPU `ink_tex`/`hl_tex` (composited with GPU `BlendMode::Multiply`), and only paints the active in-progress stroke/handles inside tight widget bounds.
- Redactions during a drag: `active_redaction_drag_index()` keeps the cached background without the dragged blur/pixelate box intact and blurs only that box (`live_redaction_patch`), re-baking the full image once on pointer release.
- Auto-copy and status exports never run mid-drag (`is_drawing()`).
- 100 % zoom means one screenshot pixel = one physical pixel, also at 125 % display scaling.

## Design rules
- Icons come from `icons.rs` only (20 × 20 Cairo grid, 1.5 stroke, round caps; Pen nib & Highlighter chisel tip show live active ink colour; Save uses a classic floppy disk) plus `assets/icons/local.snipv.ui.svg` for the desktop/dock icon and matching `AppLogo` in the title bar.
- Colours come from the `--sv-*` tokens at the top of `theme.rs`. No hard-coded colours in widgets; every token has a dark and a light value.
- Two-tier Windows 11 top chrome (`editor_window.rs`): slim drag-able title bar (`AppLogo` + `"Snippit"` + Minimize / Maximize / Close) above an airy Windows-ordered toolbar (`+ New`, Photo/Video switch, Capture Area `▾`, Timer `▾` · `Pen`, `Highlighter`, `Eraser`, `Shapes`, `Select`, `Text`, `Blur/Pixelate`, `Crop`, `Picker`, `Text actions`, `Undo`, `Redo` · `Save`, `Copy`, `»` overflow, `...`).
- Self-measuring `ResponsiveBar` adapts smoothly across 4 tiers (`Wide` -> `Medium` icon-only Copy -> `Narrow` with Area/Timer/Picker/Text Actions in `»` -> `Compact` down to `480 px` minimum window width with zero clipping; `hhomogeneous = false` on `body_stack` keeps Home/Video pages from bloating minimum size).
- Clicking `Shapes` activates/toggles the floating Shapes sub-toolbar (Arrow `▾`, Line, Box, Oval, Step, Outline `▾`, Fill `▾`) below the toolbar.
- Plain launcher start opens the compact Windows-style Home launch window (`show_home`, `560×280`) while `Win+Shift+S` and `snipv --capture` launch capture immediately.
- Buttons are icon-only with a tooltip that names the shortcut. Text only where the action is the main one (New, Copy in Wide mode, Crop, Cancel, Outline, Fill).
- The bottom bar shows: picture size · one plain sentence about the active tool · zoom. While cropping, the crop size and Cancel / Crop take the sentence's place. No shortcut lists there (they live under ⋯).
- Wording is plain and friendly, sentence case, no jargon ("picture", not "buffer"; "Crop", not "Apply crop operation").
- Destructive actions say how to get back ("Ctrl+Z brings it back").

## Checking your work (never on the live TV)

Three levels. Use all three for anything that touches behaviour.

**1. Unit tests** — logic lives in `snipv-core`, so most behaviour is testable without a screen.
```
cargo test --workspace --offline
cargo test --workspace --release --offline -- --nocapture   # enforces < 8 ms 4K frame-time guardrail
cargo build --release --offline
```

**2. Real input in an invisible GNOME Shell** — `tools/headless/`. This starts a complete,
headless GNOME Shell with its own D-Bus session and settings, loads the bridge from this repo,
and drives the real app with genuine pointer and keyboard events (Mutter RemoteDesktop).
Screenshots come from the bridge itself. Hotkeys, the capture screen, drawing, crop, undo,
recording with sound, trim and the bridge's window handling are all exercised for real.
Nothing shows on the TV and the real session's settings are untouched.
```
tools/headless/run.sh python3 tools/headless/scenario_draw_crop_undo.py
tools/headless/run.sh python3 tools/headless/scenario_crop_fills.py
tools/headless/run.sh python3 tools/headless/scenario_capture_layer.py
tools/headless/run.sh python3 tools/headless/scenario_window_fit.py
tools/headless/run.sh python3 tools/headless/scenario_ui_responsive.py     # THEME=light|dark
tools/headless/run.sh python3 tools/headless/scenario_menus_text.py
tools/headless/run.sh python3 tools/headless/scenario_record_trim.py        # THEME=light|dark
tools/headless/run.sh python3 tools/headless/scenario_fullscreen_record.py
MONITORS="3840x2160" tools/headless/run.sh python3 tools/headless/scenario_4k_multimonitor.py 4k125
MONITORS="1920x1080 1280x720" tools/headless/run.sh python3 tools/headless/scenario_4k_multimonitor.py dual
```
Each prints `PASS`/`FAIL` for its checks and `alive`/`DEAD` per step; also look at
`_work/headless/last/out/*.png`, `app.log` (panics) and `shell.log` (`JS ERROR`).
A run that only says "alive" proves little: add a `check(...)` for what should have happened.

**Aim by name, never by screen coordinates.** The window resizes and moves, so fixed pixel
positions silently click the wrong thing. In test runs the app publishes where its controls
and the picture are (`SNIPV_TEST_LAYOUT`, written by `publish_layout_for_tests`), and a
test-only Shell helper (`tools/headless/snippit-test@local`, never installed for real use)
reports where windows are and can maximize, move or resize one. `drv.py` builds on both:
`click_on('Crop')` (start of a tooltip or label), `drag_img(0.1, 0.1, 0.5, 0.5)` (fractions
of the picture), `at(name)`, `img(fx, fy)`, `state()` (window size, zoom, picture size,
maximized, video or photo), `maximize()`, `move_win()`, `resize_win()`, `snip()`,
`check(label, ok)`. Give a widget a name with `set_widget_name` if it has no tooltip.
The capture bar is drawn by the Shell, so it has its own helpers: `click_bar('Window')`,
`bar_buttons()`, `layer_open()`.

This tool is how the short-arrow crash, the dead recording start, the dead system-sound
capture, the bridge never recognising its windows, the crop handle hidden under the Cancel
button and the window growing off-screen were found; none were visible from reading code or
from static renders. The README pictures in `docs/screenshots/` come from these runs.

**3. Static renders** — fast look at a layout in both themes (no input, no Shell).
```
GTK_A11Y=none dbus-run-session -- bash -c '
  mutter --headless --virtual-monitor 1920x1080 --wayland-display snipv-test &
  sleep 2.5; export WAYLAND_DISPLAY=snipv-test
  target/release/snipv --render-preview /tmp/out.png --dark                  # editor
  target/release/snipv --render-preview /tmp/out.png --light --crop          # crop mode
  target/release/snipv --render-preview /tmp/out.png --dark --recording-bar  # floating rec bar
  target/release/snipv --render-preview /tmp/out.png --dark --text-actions   # OCR overlay + bar
  target/release/snipv --render-preview /tmp/out.png --dark --tool a --menu shapes
'
```
`--menu` takes `pen | highlighter | shapes | arrow | hide | eraser | more`; `--tool` takes `v | a | h | b | t`.
The video review screen is checked with level 2 (it needs a real video).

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
| Screen recording, trim, GIF export | Done | `Win+Shift+R` starts and stops; `org.gnome.Shell.Screencast` + `pw-record` (system/mic) + `ffmpeg` mux/trim/GIF. Verified end to end in the headless Shell (area and whole screen, with system sound). Picture quality is whatever GNOME's own recorder pipeline gives. |
| Ruler / protractor | Covered differently | Shift gives straight strokes |
| Notification after a snip | Covered differently | The editor opens directly |
| Border on every snip (setting) | Done | Under ⋯ -> "Add a border to every snip" (live canvas + copy/save export) |
| Emoji / stickers, "draw and hold" shape snapping | **Not done** | |

**Beyond Windows already:** blur and pixelate, numbered steps, editable text labels (click-away commit & double-click re-edit), colour picker,
Shift-straight ink, single-letter tool keys, select/move/reshape anything afterwards,
pen-tip pointer in true size and colour.

## Known gaps / ideas
- **Other Linux desktops / distros (beyond GNOME) [roadmap]:** use each desktop's native system screenshot/compositor backend (`xdg-desktop-portal` Screenshot/ScreenCast, KDE/KWin, or `wlr-layer-shell` + `wlr-screencopy` on wlroots) so capture always floats above everything natively via the backend—just like the GNOME Shell layer here—never falling back to a fullscreen app window, while reusing the exact same Rust editor and workflow.
- Exact pixel scaling (4K at `125 %`) and dual-monitor bar placement are now verified in the headless Shell (`scenario_4k_multimonitor.py`), though the real 4K TV still needs a live eye check for visual sharpness, glass feel, and sound/picture sync by ear.
- Microphone capture could not be tested: Stue-PC has no microphone, so its recorder quits and the bar hides the mic icon (by design). Worth a try on the laptop.
- `tesseract` is not installed, so Text actions were only tested up to the "needs one small package" bar and with sample data.
- A whole-screen recording necessarily contains the small recording bar (GNOME cannot exclude a window from its recorder); stopping with Win+Shift+R is the clean way.
- Recording quality/bitrate is GNOME's default pipeline; a custom `pipeline` option could raise it for 4K but needs testing on the real GPU.
- Moving or resizing a blur area re-processes the whole picture each step (fine at 1080p, heavier at 4K).
- Share, Print and the file dialogs open system windows and were not driven in tests.
