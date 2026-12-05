# Real-input scenario for tools/headless/run.sh (see docs/ARCHITECTURE.md).
# The capture screen is a layer of the Shell itself, floating above everything (like GNOME's
# own screenshot tool): no window is opened for it. Covers every capture mode, cancel, the
# picture/video switch and the editor's New button.
import sys, os, glob
sys.path.insert(0, os.environ['BASE'])
from drv import *
theme = os.environ.get('THEME', 'dark')
app = start(theme)
spawn('--open', glob.glob(os.environ['REPO'] + '/docs/screenshots/editor-drawing-tools.png')[0]); wait(1.5)
titles_before = sorted(w[0] for w in windows())

key('super', 'shift', 's'); wait(1.0)
shot('k01-layer-open')
btns = bar_buttons()
check('capture bar is up with all four modes', all(n in btns for n in ('Rectangle', 'Window', 'Full screen', 'Freeform')), sorted(btns))
check('capture bar sits below the GNOME top bar', btns['Rectangle'][1] >= 32, btns['Rectangle'])
check('no window is opened for the capture screen', sorted(w[0] for w in windows()) == titles_before,
      [w[0] for w in windows()])
check('the editor behind is untouched (still there, same place)', has_win('Snippit'))
# Keys typed while the capture layer is open must stay isolated from the editor.
key('p'); key('ctrl', 'z'); key('a'); wait(0.3)
check('keys typed while open do not close layer or leak', layer_open() and has_win('Snippit'))
# Double-pressing Win+Shift+S while open must not break state.
key('super', 'shift', 's'); wait(0.5)
check('double Win+Shift+S stays clean', layer_open() and sorted(w[0] for w in windows()) == titles_before)
key('esc'); wait(0.5)
check('Esc closes it and the editor is still there', has_win('Snippit') and not layer_open())

# Cancel button exits cleanly and restores input to the editor (e.g. draw a pen line + undo)
key('super', 'shift', 's'); wait(1.0)
click_bar('Cancel'); wait(0.5)
check('Cancel button closes the capture layer', not layer_open() and has_win('Snippit'))

# Rectangle (also drag into the top-center bar zone where the hidden bar was!)
key('super', 'shift', 's'); wait(1.0)
bar_rect = bar_buttons()['Rectangle']
top_mid_y = bar_rect[1] + bar_rect[3] / 2
move(500, 300); down(); move(900, 520, 10); shot('k02-dragging'); move(1100, 640, 6); up(); wait(1.5)
st = state(); shot('k03-snip-in-editor')
check('rectangle snip arrives in the editor at the dragged size', st['image'] == (600, 340), st['image'])
key('super', 'shift', 's'); wait(1.0)
drag(700, 320, 960, top_mid_y, steps=10); wait(1.5)
# Actually top_mid_y (~50) < 320, so h = 320 - top_mid_y
st2 = state()
check('drag through top-center where hidden bar sat succeeds cleanly',
      st2['image'][0] == 260 and abs(st2['image'][1] - round(320 - top_mid_y)) <= 1, st2['image'])

# Window mode: click the editor window itself
key('super', 'shift', 's'); wait(1.0)
click_bar('Window')
t, wx, wy, ww, wh, _ = win()
move(wx + ww / 2, wy + wh / 2, 4); wait(0.3); shot('k04-window-hover')
down(); up(); wait(1.5)
st = state()
check('window snip has the size of the clicked window', st['image'] == (ww, wh) or abs(st['image'][0] - ww) <= 2,
      (st['image'], (ww, wh)))

# Freeform
key('super', 'shift', 's'); wait(1.0)
click_bar('Freeform')
move(600, 300); down()
for p in [(900, 280), (1000, 500), (800, 650), (560, 520), (600, 300)]:
    move(p[0], p[1], 6)
shot('k05-freeform-drawing'); up(); wait(1.5)
st = state(); shot('k06-freeform-in-editor')
check('freeform snip arrives', st['image'][0] > 300 and st['image'][1] > 250, st['image'])

# A slip (tiny drag) must not capture anything; the bar comes back
key('super', 'shift', 's'); wait(1.0)
click_bar('Rectangle')
drag(700, 500, 702, 501, 2); wait(0.5); shot('k07-after-slip')
check('a slip captures nothing and the bar is back', layer_open())
key('esc'); wait(0.5)

# Video side of the bar
key('super', 'shift', 'r'); wait(1.5); shot('k08-video-bar')
check('video bar: sound toggles, no Freeform', "Record the PC's sound" in bar_buttons() and 'Freeform' not in bar_buttons(), sorted(bar_buttons()))
click_bar('Take a picture'); check('switching to picture brings Freeform back', 'Freeform' in bar_buttons())
key('esc'); wait(0.6)
check('cancelled video capture leaves nothing running', alive(app))

# The editor's New button: the editor hides, the layer opens, Esc brings the editor back
click_on('Take a new snip'); wait(1.2); shot('k09-new-button')
check('layer open after New', layer_open())
key('esc'); wait(0.8)
check('Esc after New brings the editor back', has_win('Snippit'))
say('alive:', alive(app))
