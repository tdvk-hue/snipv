# Real-input scenario for tools/headless/run.sh (see docs/ARCHITECTURE.md).
# A crop must look exactly like a fresh snip of that size: it fills the window the same way.
import sys, os
sys.path.insert(0, os.environ['BASE'])
from drv import *
app = start(os.environ.get('THEME', 'dark'))
key('super', 'shift', 's'); wait(1.5)
drag(420, 260, 1300, 800); wait(1.5)
shot('c01-fresh-snip')
key('a'); drag(700, 700, 1000, 560)
key('c'); wait(0.3)
drag(523, 296, 760, 420); drag(1397, 838, 1180, 700); key('enter'); wait(0.8)
shot('c02-cropped-fills')
key('ctrl', '0'); wait(0.5); shot('c03-true-size')      # zoom shortcut: fill <-> true size
key('ctrl', '0'); wait(0.5)
key('ctrl', 'z'); wait(0.6); shot('c04-crop-undone')
key('ctrl', 'y'); wait(0.6); shot('c05-crop-redone')      # back to the crop, filling again
key('ctrl', 'z'); wait(0.4); key('ctrl', 'y'); wait(0.4); key('ctrl', 'z'); wait(0.6)
shot('c06-back-and-forth')
say('alive:', alive(app))
