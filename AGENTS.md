# Snippit — Project Rules

- **Workspace:** `~/Projects/snipv` (app display name: **Snippit**; folder, Rust crates, and internal extension/D-Bus IDs stay `snipv`)
- **Purpose:** Byte-for-byte Windows 11 Snipping Tool behavior on Linux (GNOME Wayland, 4K @ 125% scaling) — improved with blur/pixelate redaction, step badges, color picker, and seamless ClipV integration.
- **Start here:** `docs/ARCHITECTURE.md` — the map of the code, the behaviour and design rules that must not regress, and the Windows-parity checklist (what is done, what is missing). Update it when you change behaviour.
- **Goal:** every feature of Windows 11 Snipping Tool as a minimum, same workflow and behaviour, only better. Simple and friendly; undo and the drawing tools matter most to Thomas.
- **Architecture:** Maximum Rust (`snipv-core`, `snipv-ui`), with only a paper-thin GNOME Shell 50/51 bridge (`extension/snipv@thomasdavik/`) for global `Super+Shift+S`, instant silent stage capture (`Shell.Screenshot`), window frame enumeration, Dual Kawase frosted glass, and clipboard handoff.
- **Privacy & Security:**
  - Zero network access. All capture, annotation, and redaction happen locally.
  - Never put secrets, keys, tokens, or personal data in git-tracked files.
- **UI & Design:**
  - Pure GTK4 (`gtk4 = "0.11"`, `v4_20`), matching ClipV's neutral dark/light frosted-glass visual style.
  - Icons only from `crates/snipv-ui/src/icons.rs` (no emoji / Unicode symbols / theme icons); colours only from the `--sv-*` tokens in `theme.rs`.
  - Supports both **Dark** and **Light** modes (following GNOME system color-scheme by default, with user override).
  - Byte-for-byte Windows 11 Snipping Tool crop behavior: cropping turns the cropped region into the active photo with all drawn annotations preserved in place (and Undo restores the uncropped photo + annotations).
- **Build & Verification:**
  - Always pass `--offline` to `cargo test` / `cargo build` on Stue-PC.
  - Never show windows on the live TV to test; never close Steam/games. Use `dbus-run-session -- mutter --headless --virtual-monitor 1920x1080` + `snipv --render-preview` to verify UI changes visually.
- **Git:** Approved private GitHub account: `tdvk-hue`. Commit locally; never push unless Thomas explicitly approves.
- **Handover:** Keep `HANDOVER.md` updated locally at the end of multi-step sessions (`HANDOVER.md` is gitignored and never pushed).
