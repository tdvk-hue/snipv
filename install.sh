#!/bin/sh
# One installer for every desktop: it picks the variant that fits the session
# it is run in. GNOME (below) or Hyprland / Omarchy (hyprland/install.sh).
set -e
cd "$(dirname "$0")"

if [ -n "$HYPRLAND_INSTANCE_SIGNATURE" ]; then
    exec sh hyprland/install.sh "$@"
fi

UUID="snipv@thomasdavik"
EXT="$HOME/.local/share/gnome-shell/extensions/$UUID"
BIN_DIR="$HOME/.local/bin"

SKIP_TESTS=0
for arg in "$@"; do
    case "$arg" in
        --skip-tests) SKIP_TESTS=1 ;;
        -h|--help)
            echo "Usage: ./install.sh [--skip-tests]"
            exit 0
            ;;
        *)
            echo "Unknown option: $arg" >&2
            exit 1
            ;;
    esac
done

for cmd in cargo rustc pkg-config glib-compile-schemas python3; do
    if ! command -v "$cmd" >/dev/null 2>&1; then
        echo "Missing required tool: $cmd" >&2
        exit 1
    fi
done
if ! pkg-config --exists gtk4 2>/dev/null; then
    echo "Missing gtk4 development headers (sudo dnf install gtk4-devel)" >&2
    exit 1
fi

if [ "$SKIP_TESTS" != "1" ]; then
    echo "== Running Rust test suite"
    cargo test --workspace --offline -q
fi

echo "== Building release binary"
cargo build --release --offline --workspace

echo "== Installing Snippit binary and desktop/D-Bus entries"
ICON_DIR="$HOME/.local/share/icons/hicolor/scalable/apps"
mkdir -p "$BIN_DIR" "$ICON_DIR" "$HOME/.local/share/dbus-1/services" "$HOME/.config/autostart" "$HOME/.local/share/applications"
install -m 755 target/release/snipv "$BIN_DIR/snipv.new"
mv -f "$BIN_DIR/snipv.new" "$BIN_DIR/snipv"
ln -sf "$BIN_DIR/snipv" "$BIN_DIR/snippit"
install -m 644 assets/icons/local.snipv.ui.svg "$ICON_DIR/local.snipv.ui.svg"
gtk-update-icon-cache -f -t "$HOME/.local/share/icons/hicolor" 2>/dev/null || true

cat > "$HOME/.local/share/dbus-1/services/local.snipv.ui.service" <<SVC
[D-BUS Service]
Name=local.snipv.ui
Exec=$BIN_DIR/snipv --gapplication-service
SVC

cat > "$HOME/.config/autostart/snipv-ui.desktop" <<DESK
[Desktop Entry]
Type=Application
Name=Snippit (background)
Exec=$BIN_DIR/snipv --background
NoDisplay=true
X-GNOME-Autostart-enabled=true
DESK

cat > "$HOME/.local/share/applications/local.snipv.ui.desktop" <<DESK
[Desktop Entry]
Type=Application
Name=Snippit
Comment=Windows-style Snipping Tool and editor (Super+Shift+S / Super+Shift+R)
Exec=$BIN_DIR/snipv
Icon=local.snipv.ui
DBusActivatable=true
StartupNotify=true
Categories=Utility;Graphics;
Keywords=snippit;screenshot;snip;snipping;record;annotate;blur;crop;win+shift+s;
Actions=capture;

[Desktop Action capture]
Name=Take a new snip
Exec=$BIN_DIR/snipv --capture
DESK
update-desktop-database "$HOME/.local/share/applications" 2>/dev/null || true

echo "== Installing GNOME Shell 50/51 bridge extension"
mkdir -p "$EXT/schemas"
install -m 644 extension/snipv@thomasdavik/extension.js \
    extension/snipv@thomasdavik/glass.js \
    extension/snipv@thomasdavik/overlay.js \
    extension/snipv@thomasdavik/stylesheet.css \
    extension/snipv@thomasdavik/metadata.json "$EXT/"
install -m 644 extension/snipv@thomasdavik/schemas/*.gschema.xml "$EXT/schemas/"
glib-compile-schemas --strict "$EXT/schemas"

# Free <Shift><Super>s from GNOME's built-in screenshot UI while keeping Print and Super+S intact.
CURRENT_UI=$(gsettings get org.gnome.shell.keybindings show-screenshot-ui 2>/dev/null || echo "")
case "$CURRENT_UI" in
    *"<Shift><Super>s"*)
        UPDATED=$(printf '%s' "$CURRENT_UI" | python3 -c "import ast,sys; l=ast.literal_eval(sys.stdin.read().replace('@as ','')); print([x for x in l if x != '<Shift><Super>s'])")
        gsettings set org.gnome.shell.keybindings show-screenshot-ui "$UPDATED"
        echo "Freed Super+Shift+S from GNOME screenshot UI (Print and Super+S remain intact)"
        ;;
esac

# Instant <Shift><Super>s fallback for current session; extension removes it on next login.
KB="/org/gnome/settings-daemon/plugins/media-keys/custom-keybindings/snipv/"
KBS="/org/gnome/settings-daemon/plugins/media-keys/custom-keybindings"
LIST=$(dconf read "$KBS" 2>/dev/null || echo "")
if gnome-extensions info "$UUID" 2>/dev/null | grep -q "ACTIVE"; then
    EXT_ACTIVE=1
else
    EXT_ACTIVE=0
fi
case "$LIST" in
    *"$KB"*) HAVE_FALLBACK=1 ;;
    *) HAVE_FALLBACK=0 ;;
esac
if [ "$EXT_ACTIVE" = "1" ] && [ "$HAVE_FALLBACK" = "0" ]; then
    echo "Super+Shift+S is already handled by the running Snippit extension"
else
    dconf write "${KB}name" "'Snippit Capture'"
    dconf write "${KB}command" "'$BIN_DIR/snipv --capture'"
    dconf write "${KB}binding" "'<Shift><Super>s'"
    case "$LIST" in
        *"$KB"*) ;;
        ""|"@as []") dconf write "$KBS" "['$KB']" ;;
        *) dconf write "$KBS" "${LIST%]}, '$KB']" ;;
    esac
fi

if ! gnome-extensions enable "$UUID" 2>/dev/null; then
    current=$(gsettings get org.gnome.shell enabled-extensions)
    case "$current" in
        *"'$UUID'"*) ;;
        *) gsettings set org.gnome.shell enabled-extensions "$(printf '%s' "$current" |
               python3 -c "import ast,sys; l=ast.literal_eval(sys.stdin.read().replace('@as ','')); print(l+['$UUID'])")" ;;
    esac
fi

echo "== Prewarming Snippit in background"
pkill -x snipv 2>/dev/null && sleep 0.3 || true
if [ -z "${WAYLAND_DISPLAY:-}${DISPLAY:-}" ]; then
    for var in WAYLAND_DISPLAY DISPLAY; do
        val=$(systemctl --user show-environment 2>/dev/null | sed -n "s/^$var=//p")
        [ -n "$val" ] && export "$var=$val"
    done
fi
if [ -n "${WAYLAND_DISPLAY:-}${DISPLAY:-}" ]; then
    setsid "$BIN_DIR/snipv" --background >/dev/null 2>&1 < /dev/null &
fi

echo
echo "Done! Log out and log back in once so GNOME Shell loads Snippit on Super+Shift+S."
