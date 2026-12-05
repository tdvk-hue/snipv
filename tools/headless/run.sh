#!/bin/bash
# Runs a real but INVISIBLE GNOME Shell (its own D-Bus, its own settings, a virtual
# 1920x1080 screen), loads the Snippit bridge from this repo, then runs a command inside it.
# Nothing appears on the real screen and the real session's settings are not touched.
#
#   tools/headless/run.sh python3 tools/headless/scenario_draw_crop_undo.py
#   THEME=light tools/headless/run.sh python3 tools/headless/scenario_record_trim.py
#
# Each run gets a fresh folder under _work/headless/runs/ (gitignored); `_work/headless/last`
# points at the newest. Screenshots, app.log and shell.log are in its out/ folder.
# Build first: cargo build --release --offline
BASE="$(cd "$(dirname "$0")" && pwd)"
REPO="$(cd "$BASE/../.." && pwd)"
WORK="$REPO/_work/headless"
mkdir -p "$WORK/runs"
HS="$(mktemp -d "$WORK/runs/run-XXXXXX")"
ln -sfn "$HS" "$WORK/last"
mkdir -p "$HS/config" "$HS/data/gnome-shell/extensions" "$HS/pics" "$HS/vids" "$HS/out"
cp -r "$REPO/extension/snipv@thomasdavik" "$HS/data/gnome-shell/extensions/"
cp -r "$BASE/snippit-test@local" "$HS/data/gnome-shell/extensions/"
glib-compile-schemas "$HS/data/gnome-shell/extensions/snipv@thomasdavik/schemas"
export XDG_CONFIG_HOME="$HS/config" XDG_DATA_HOME="$HS/data" XDG_PICTURES_DIR="$HS/pics" XDG_VIDEOS_DIR="$HS/vids"
export GTK_A11Y=none HS REPO BASE
export SNIPV_BIN="$REPO/target/release/snipv"
# The app writes where its buttons and the picture are (test runs only), so scenarios can
# click things by name: see at()/img() in drv.py.
export SNIPV_TEST_LAYOUT="$HS/out/layout.json"
export MONITORS="${MONITORS:-1920x1080}"
dbus-run-session -- bash -c '
  gsettings set org.gnome.shell welcome-dialog-last-shown-version "999"
  gsettings set org.gnome.desktop.interface enable-animations false
  gsettings set org.gnome.desktop.peripherals.mouse accel-profile "flat"
  gsettings set org.gnome.desktop.peripherals.mouse speed 0.0
  gsettings set org.gnome.shell disable-user-extensions false
  gsettings set org.gnome.shell enabled-extensions "[\"snipv@thomasdavik\", \"snippit-test@local\"]"
  gsettings --schemadir "$HS/data/gnome-shell/extensions/snipv@thomasdavik/schemas" set org.gnome.shell.extensions.snipv keep-resident false
  VM_ARGS=()
  for m in $MONITORS; do
    VM_ARGS+=(--virtual-monitor "$m")
  done
  gnome-shell --headless --wayland --no-x11 --wayland-display snipv-hs "${VM_ARGS[@]}" >"$HS/out/shell.log" 2>&1 &
  SHELL_PID=$!
  for i in $(seq 1 40); do
    gdbus call --session -d org.gnome.Shell -o /org/gnome/Shell -m org.freedesktop.DBus.Peer.Ping >/dev/null 2>&1 && break
    sleep 0.25
  done
  sleep 2
  export WAYLAND_DISPLAY=snipv-hs
  "$@" 2>>"$HS/out/cmd.log"
  RC=$?
  kill $SHELL_PID 2>/dev/null; wait $SHELL_PID 2>/dev/null
  exit $RC
' _ "$@"
