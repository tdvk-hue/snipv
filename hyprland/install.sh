#!/bin/sh
# Installs Snippit on Hyprland / Omarchy for the current user.
# No root needed. Safe to run again after changes.
#
#   ~/.local/bin/                snipv (+ snippit), snipv-hypr-capture (the capture screen:
#                                Omarchy's area picker in place of the GNOME Shell layer)
#   ~/.config/hypr/snipv.lua     window rules, shortcuts, autostart
#   ~/.local/share/applications  launcher entry
#
# Needs: rust (rustup), gtk4, grim, slurp, jq, gpu-screen-recorder, ffmpeg, pipewire
# (pw-record). All but Rust ship with Omarchy. Optional: tesseract (text actions).
set -e
cd "$(dirname "$0")/.."
PATH="$HOME/.cargo/bin:$PATH"
BIN="$HOME/.local/bin"

for arg in "$@"; do
    case "$arg" in
        --skip-tests) ;;   # accepted for the shared ./install.sh; this variant runs none
        -h|--help) echo "Usage: ./install.sh"; exit 0 ;;
        *) echo "Unknown option: $arg" >&2; exit 1 ;;
    esac
done

for p in cargo grim slurp jq hyprctl omarchy-capture-region gpu-screen-recorder ffmpeg pw-record; do
    command -v "$p" >/dev/null || { echo "Missing: $p" >&2; exit 1; }
done

echo "== Building"
cargo build --release --workspace

echo "== Installing programs"
mkdir -p "$BIN"
install -m 755 target/release/snipv "$BIN/snipv.new"
mv -f "$BIN/snipv.new" "$BIN/snipv"
ln -sf "$BIN/snipv" "$BIN/snippit"
install -m 755 hyprland/snipv-hypr-capture "$BIN/snipv-hypr-capture"

echo "== Launcher entry and icon"
ICON_DIR="$HOME/.local/share/icons/hicolor/scalable/apps"
mkdir -p "$ICON_DIR" "$HOME/.local/share/dbus-1/services" "$HOME/.local/share/applications"
install -m 644 assets/icons/local.snipv.ui.svg "$ICON_DIR/local.snipv.ui.svg"
gtk-update-icon-cache -f -t "$HOME/.local/share/icons/hicolor" 2>/dev/null || true
cat > "$HOME/.local/share/dbus-1/services/local.snipv.ui.service" <<SVC
[D-BUS Service]
Name=local.snipv.ui
Exec=$BIN/snipv --gapplication-service
SVC
cat > "$HOME/.local/share/applications/local.snipv.ui.desktop" <<DESK
[Desktop Entry]
Type=Application
Name=Snippit
Comment=Windows-style Snipping Tool and editor (Super+Shift+S / Super+Shift+R)
Exec=$BIN/snipv
Icon=local.snipv.ui
DBusActivatable=true
StartupNotify=true
Categories=Utility;Graphics;
Keywords=snippit;screenshot;snip;snipping;record;annotate;blur;crop;
Actions=capture;

[Desktop Action capture]
Name=Take a new snip
Exec=$BIN/snipv --capture
DESK
update-desktop-database "$HOME/.local/share/applications" 2>/dev/null || true

echo "== Hyprland rules and shortcuts"
HYPR="$HOME/.config/hypr"
install -m 644 hyprland/snipv.lua "$HYPR/snipv.lua"
if ! grep -q 'require("hypr.snipv")' "$HYPR/hyprland.lua"; then
    # Before the personal bindings, so those still win.
    if grep -q '^require("hypr.bindings")' "$HYPR/hyprland.lua"; then
        sed -i 's|^require("hypr.bindings")|require("hypr.snipv")\n&|' "$HYPR/hyprland.lua"
    else
        printf '\nrequire("hypr.snipv")\n' >> "$HYPR/hyprland.lua"
    fi
fi
hyprctl reload >/dev/null 2>&1 || true

# Restart the resident app so the new build is the one that answers.
pkill -x snipv 2>/dev/null || true
( setsid "$BIN/snipv" --background >/dev/null 2>&1 & )

echo "Done. Super+Shift+S snips, Super+Shift+R records (same keys stop)."
