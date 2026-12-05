# Real-input scenario for tools/headless/run.sh (see docs/ARCHITECTURE.md).
# Prints "alive"/"DEAD" after each step; screenshots land in _work/headless/last/out/.
import sys, os
sys.path.insert(0, os.environ['BASE'])
from drv import *
theme = os.environ.get('THEME', 'light')
app = start(theme)
key('super', 'shift', 's'); wait(1.5)
drag(420, 260, 1300, 800); wait(1.5)
shot('m00-editor')
click(935, 240); wait(0.6); shot('m01-shapes-menu'); key('esc'); wait(0.3)
key('t'); click(700, 500); wait(0.4); typ('abc'); key('enter'); wait(0.3)
dclick(712, 512); wait(0.5); shot('m02-reedit'); typ('d'); key('enter'); wait(0.3)
say('after text:', alive(app))
shot('m03-text-done')
click(1133, 240); wait(0.8); shot('m04-text-actions')
key('esc'); wait(0.3)
click(1419, 240); wait(0.6); shot('m05-more')
key('esc')
say('end:', alive(app))
