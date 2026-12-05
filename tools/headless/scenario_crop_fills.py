# Real-input scenario for tools/headless/run.sh (see docs/ARCHITECTURE.md).
# A crop must look exactly like a fresh snip of that size: it fills the window the same way.
import sys, os
sys.path.insert(0, os.environ['BASE'])
from drv import *
app = start(os.environ.get('THEME', 'dark'))
key('super', 'shift', 's'); wait(1.5)
drag(420, 260, 1300, 800); wait(1.5)
fresh = state()
shot('c01-fresh-snip')
key('a'); drag_img(0.20, 0.75, 0.55, 0.49)
key('c'); wait(0.3)
drag_img(0.0, 0.0, 0.27, 0.23); drag_img(1.0, 1.0, 0.75, 0.74); key('enter'); wait(0.9)
shot('c02-cropped-fills')
key('ctrl', '0'); wait(0.5); shot('c03-true-size')      # zoom shortcut: fill <-> true size
key('ctrl', '0'); wait(0.5)
key('ctrl', 'z'); wait(0.6); shot('c04-crop-undone')
key('ctrl', 'y'); wait(0.6); shot('c05-crop-redone')      # back to the crop, filling again
key('ctrl', 'z'); wait(0.4); key('ctrl', 'y'); wait(0.4); key('ctrl', 'z'); wait(0.6)
shot('c06-back-and-forth')
check('back and forth ends on the full picture, same as a fresh snip', state()['win'] == fresh['win'] and state()['image'] == fresh['image'], state())
say('alive:', alive(app))
