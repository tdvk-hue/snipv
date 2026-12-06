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

# 4. Responsive tier (~880 px): fits cleanly without right-edge clip
resize_win(880, 620)
wait(0.6)
lay_med = layout('Snippit')
med_names = [i['name'] for i in lay_med['items']]
mw = win()[3]
shot('u04-medium')
check('medium width fits all visible buttons without right-edge clip',
      unclipped(lay_med, mw) and ('Crop (C or Ctrl+R)' in med_names or 'More tools' in med_names),
      (mw, 'More tools' in med_names, [i for i in lay_med['items'] if i['name'] == 'Settings and shortcuts']))

# 5. Responsive tier 3 (narrow 540 px): window shrinks cleanly & shows » overflow button without clip
resize_win(540, 500)
wait(0.6)
_, _, _, nw, nh, _ = win('Snippit')
lay_narrow = layout('Snippit')
narrow_names = [i['name'] for i in lay_narrow['items']]
shot('u05-narrow')
check('narrow window shrinks cleanly <= 560 px', nw <= 560, (nw, nh))
check('narrow window shows overflow menu, hides secondary tools, and never clips right edge',
      'More tools' in narrow_names and 'Crop (C or Ctrl+R)' not in narrow_names and unclipped(lay_narrow, nw),
      (nw, 'More tools' in narrow_names, [i for i in lay_narrow['items'] if i['name'] == 'Settings and shortcuts']))

click_on('More tools')
wait(0.5)
shot('u06-overflow-open')
key('esc')
wait(0.3)
check('app stayed alive across all layout tiers', alive(app))
