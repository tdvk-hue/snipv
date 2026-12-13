#!/bin/sh
set -e

UUID="snipv@thomasdavik"
EXT="$HOME/.local/share/gnome-shell/extensions/$UUID"
BIN="$HOME/.local/bin/snipv"

pkill -x snipv 2>/dev/null || true

# Hyprland / Omarchy variant: its capture script, rules and the line that loads them.
rm -f "$HOME/.local/bin/snipv-hypr-capture" "$HOME/.config/hypr/snipv.lua"
if [ -f "$HOME/.config/hypr/hyprland.lua" ]; then
    sed -i '/^require("hypr.snipv")$/d' "$HOME/.config/hypr/hyprland.lua"
    hyprctl reload >/dev/null 2>&1 || true
fi

gnome-extensions disable "$UUID" 2>/dev/null || true
rm -rf "$EXT" \
    "$BIN" \
    "$HOME/.local/bin/snippit" \
    "$HOME/.local/share/icons/hicolor/scalable/apps/local.snipv.ui.svg" \
    "$HOME/.local/share/dbus-1/services/local.snipv.ui.service" \
    "$HOME/.config/autostart/snipv-ui.desktop" \
    "$HOME/.local/share/applications/local.snipv.ui.desktop"

# Restore <Shift><Super>s to GNOME's screenshot UI if missing
CURRENT_UI=$(gsettings get org.gnome.shell.keybindings show-screenshot-ui 2>/dev/null || echo "")
if [ -n "$CURRENT_UI" ] && ! printf '%s' "$CURRENT_UI" | grep -q "<Shift><Super>s"; then
    UPDATED=$(printf '%s' "$CURRENT_UI" | python3 -c "import ast,sys; l=ast.literal_eval(sys.stdin.read().replace('@as ','')); print(l+['<Shift><Super>s'])")
    gsettings set org.gnome.shell.keybindings show-screenshot-ui "$UPDATED" 2>/dev/null || true
fi

KB="/org/gnome/settings-daemon/plugins/media-keys/custom-keybindings/snipv/"
KBS="/org/gnome/settings-daemon/plugins/media-keys/custom-keybindings"
LIST=$(dconf read "$KBS" 2>/dev/null || echo "")
if printf '%s' "$LIST" | grep -q "$KB"; then
    UPDATED=$(printf '%s' "$LIST" | python3 -c "import ast,sys; l=ast.literal_eval(sys.stdin.read().replace('@as ','')); print([x for x in l if x != '$KB'])")
    dconf write "$KBS" "$UPDATED" 2>/dev/null || true
fi

echo "Snippit uninstalled."
