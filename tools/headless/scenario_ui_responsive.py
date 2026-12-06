# Real-input scenario for tools/headless/run.sh (see docs/ARCHITECTURE.md).
# Checks Home launch window, slim titlebar window controls, floating Shapes sub-toolbar,
# and 4-tier responsive toolbar scaling + overflow menu down to ~540 px.
import os
import subprocess
import sys

sys.path.insert(0, os.environ['BASE'])
from drv import *

theme = os.environ.get('THEME', 'dark')
app = start(theme)

def unclipped(lay, ww):
    more = [i for i in lay['items'] if i['name'] == 'Settings and shortcuts']
    return bool(more) and more[0]['x'] + more[0]['w'] <= ww

# 1. Plain launch (`snipv` with no args) opens the compact Home window (no immediate freeze)
subprocess.Popen([BIN])
wait(1.0)
_, _, _, hw, hh, _ = win('Snippit')
lay_home = layout('Snippit')
home_names = [i['name'] for i in lay_home['items']]
shot('u01-home')
check('home window is compact', hw <= 600 and hh <= 340, (hw, hh))
check('home window shows + New & Photo/Video toggle, hides Pen/Save, no clip',
      any(n.startswith('Take a new snip') for n in home_names)
      and any(n.startswith('Snip mode') for n in home_names)
      and not any(n.startswith('Pen (P)') for n in home_names)
      and not any(n.startswith('Save as a file') for n in home_names)
      and unclipped(lay_home, hw),
      (hw, sorted(home_names)))

# 2. Take a snip -> opens full editor with title bar controls + Windows-ordered toolbar
snip()
_, _, _, ww, _, _ = win('Snippit')
lay_wide = layout('Snippit')
wide_names = [i['name'] for i in lay_wide['items']]
shot('u02-editor-wide')
check('title bar has Minimize, Maximize, Close and no right-edge clip',
      'Minimize' in wide_names and 'Maximize' in wide_names and 'Close' in wide_names
      and unclipped(lay_wide, ww),
      (ww, [i for i in lay_wide['items'] if i['name'] == 'Settings and shortcuts']))
check('wide editor hides overflow button when wide enough, else fits without clip',
      ('More tools' not in wide_names) or unclipped(lay_wide, ww),
      (ww, 'More tools' in wide_names))

# 3. Shapes sub-toolbar appears on Shapes click, updates shape, hides on Pen switch
click_on('Shapes: arrow')
wait(0.4)
lay_shapes = layout('Snippit')
shape_names = [i['name'] for i in lay_shapes['items']]
shot('u03-shapes-subbar')
check('shapes sub-toolbar visible with Outline & Fill',
      any(n.startswith('Outline colour') for n in shape_names)
      and any(n.startswith('Shape fill') for n in shape_names)
      and any(n.startswith('Rectangle (R)') for n in shape_names),
      [n for n in shape_names if 'Outline' in n or 'fill' in n or 'Rectangle' in n])
click_on('Rectangle (R)')
wait(0.2)
drag_img(0.25, 0.25, 0.65, 0.55)
wait(0.2)
key('p')
wait(0.3)
lay_pen = layout('Snippit')
pen_names = [i['name'] for i in lay_pen['items']]
check('shapes sub-toolbar hides when switching to Pen',
      not any(n.startswith('Outline colour') for n in pen_names))

# 4. Responsive ~880 px: compacts spacing/labels without hiding editing tools
resize_win(880, 620)
wait(0.6)
lay_med = layout('Snippit')
med_names = [i['name'] for i in lay_med['items']]
mw = win()[3]
shot('u04-medium')
check('medium width keeps editing tools visible without right-edge clip',
      unclipped(lay_med, mw)
      and 'Crop (C or Ctrl+R)' in med_names
      and 'Text (T)' in med_names,
      (mw, 'Crop (C or Ctrl+R)' in med_names, [i for i in lay_med['items'] if i['name'] == 'Settings and shortcuts']))

# 4b. Mid-narrow ~720 px: capture setup controls fold to », core editing icons stay on bar
resize_win(720, 560)
wait(0.6)
lay_720 = layout('Snippit')
names_720 = [i['name'] for i in lay_720['items']]
w720 = win()[3]
shot('u04b-mid720')
check('720px keeps Text, Hide, Crop, Shapes, Pen visible without clip',
      unclipped(lay_720, w720)
      and 'Text (T)' in names_720
      and 'Hide private details (blur or pixelate)' in names_720
      and 'Crop (C or Ctrl+R)' in names_720
      and any(n.startswith('Shapes:') for n in names_720)
      and 'Pen (P)' in names_720,
      (w720, sorted(names_720)))

# 5. Narrow 540 px: window shrinks cleanly & shows » overflow button without clip
resize_win(540, 500)
wait(0.6)
_, _, _, nw, nh, _ = win('Snippit')
lay_narrow = layout('Snippit')
narrow_names = [i['name'] for i in lay_narrow['items']]
shot('u05-narrow')
check('narrow window shrinks cleanly <= 560 px', nw <= 560, (nw, nh))
check('narrow window keeps Pen & Shapes, shows overflow menu, and never clips right edge',
      'More tools' in narrow_names
      and 'Pen (P)' in narrow_names
      and any(n.startswith('Shapes:') for n in narrow_names)
      and unclipped(lay_narrow, nw),
      (nw, 'More tools' in narrow_names, sorted(narrow_names)))

click_on('More tools')
wait(0.5)
shot('u06-overflow-open')
key('esc')
wait(0.3)

# 6. With GNOME animations enabled, + New and Win+Shift+S never freeze the fading Home window
if theme == 'dark':
    subprocess.run(['gsettings', 'set', 'org.gnome.desktop.interface', 'enable-animations', 'true'], check=True)
    click_on('Close')
    wait(0.4)
    subprocess.Popen([BIN])
    wait(1.0)
    _, wx, wy, ww, wh, _ = win('Snippit')
    prev_snip = latest_saved_snip()
    click_on('Take a new snip')
    for _ in range(30):
        if layer_open():
            break
        wait(0.1)
    shot('u07-after-new-anim')
    drag(wx + 60, wy + 60, wx + ww - 60, wy + wh - 60)
    wait(1.5)
    new_snip = wait_for_new_snip(prev_snip)
    # Sample center brightness of the captured PNG: wallpaper is bright (> 90), dark Snippit ~28
    import gi
    gi.require_version('GdkPixbuf', '2.0')
    from gi.repository import GdkPixbuf
    pb = GdkPixbuf.Pixbuf.new_from_file(new_snip)
    px = pb.get_pixels()
    nch = pb.get_n_channels()
    rs = pb.get_rowstride()
    cx, cy = pb.get_width() // 2, pb.get_height() // 2
    samples = []
    for dy in range(-10, 11, 5):
        for dx in range(-10, 11, 5):
            off = (cy + dy) * rs + (cx + dx) * nch
            samples.append((px[off] + px[off + 1] + px[off + 2]) / 3.0)
    mean_luma = sum(samples) / len(samples)
    check('animated + New leaves zero Home-window ghost in snip', mean_luma > 90.0, round(mean_luma, 1))

    # Visually capture Settings popover (shows "Freeze the screen while picking an area" + Space shortcut)
    click_on('Settings and shortcuts')
    wait(0.5)
    shot('u07b-settings-freeze')
    key('esc')
    wait(0.3)

    # Enable freeze_on_capture in settings.json and verify animated + New still leaves zero ghost
    import json
    settings_path = os.path.join(os.environ['XDG_CONFIG_HOME'], 'snipv', 'settings.json')
    cfg = {}
    if os.path.exists(settings_path):
        with open(settings_path) as f:
            cfg = json.load(f)
    cfg['freeze_on_capture'] = True
    with open(settings_path, 'w') as f:
        json.dump(cfg, f)

    click_on('Close')
    wait(0.4)
    subprocess.Popen([BIN])
    wait(1.0)
    _, wx, wy, ww, wh, _ = win('Snippit')
    prev_snip = latest_saved_snip()
    click_on('Take a new snip')
    for _ in range(30):
        if layer_open():
            break
        wait(0.1)
    shot('u07c-after-new-anim-freeze')
    drag(wx + 60, wy + 60, wx + ww - 60, wy + wh - 60)
    wait(1.5)
    new_snip_freeze = wait_for_new_snip(prev_snip)
    pb_f = GdkPixbuf.Pixbuf.new_from_file(new_snip_freeze)
    px_f, nch_f, rs_f = pb_f.get_pixels(), pb_f.get_n_channels(), pb_f.get_rowstride()
    cx_f, cy_f = pb_f.get_width() // 2, pb_f.get_height() // 2
    samples_f = [
        (px_f[(cy_f + dy) * rs_f + (cx_f + dx) * nch_f]
         + px_f[(cy_f + dy) * rs_f + (cx_f + dx) * nch_f + 1]
         + px_f[(cy_f + dy) * rs_f + (cx_f + dx) * nch_f + 2]) / 3.0
        for dy in range(-10, 11, 5)
        for dx in range(-10, 11, 5)
    ]
    mean_luma_freeze = sum(samples_f) / len(samples_f)
    check('animated + New with Freeze ON leaves zero Home-window ghost', mean_luma_freeze > 90.0, round(mean_luma_freeze, 1))

    cfg['freeze_on_capture'] = False
    with open(settings_path, 'w') as f:
        json.dump(cfg, f)

    # Relaunch Home and trigger Super+Shift+S directly -> hides Home window & restores on Esc
    click_on('Close')
    wait(0.4)
    subprocess.Popen([BIN])
    wait(0.8)
    key('super', 'shift', 's')
    wait(0.8)
    shot('u08-after-hotkey-from-home')
    check('Super+Shift+S from Home opens capture layer cleanly', layer_open())
    key('esc')
    wait(0.6)
    check('Esc restores Home window after hotkey cancel', has_win('Snippit'))

check('app stayed alive across all layout tiers', alive(app))
