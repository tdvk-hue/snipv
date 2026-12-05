# Real-input scenario for tools/headless/run.sh (see docs/ARCHITECTURE.md).
# Every drawing tool, select/move, eraser, crop with handles, then undo all the way back
# through the crop and redo forward. Aims by name (at/img), not by screen coordinates.
import sys, os
sys.path.insert(0, os.environ['BASE'])
from drv import *
app = start(os.environ.get('THEME', 'dark'))
snip()
def chk(tag):
    say(tag, 'alive' if alive(app) else 'DEAD')
def count_undo():
    return [i['name'] for i in layout()['items']]

drag_img(0.09, 0.22, 0.27, 0.37, 20); chk('pen')                 # pen is the default tool
key('a'); drag_img(0.20, 0.86, 0.55, 0.64); chk('arrow')
shot('e01-arrow-drawn')
drag_img(0.55, 0.64, 0.72, 0.49); chk('arrow-reshape')           # grab the arrow tip handle
key('r'); keydown('shift'); drag_img(0.72, 0.06, 0.89, 0.28); keyup('shift'); chk('rect-square')
key('h'); keydown('shift'); drag_img(0.04, 0.56, 0.43, 0.58); keyup('shift'); chk('highlighter')
key('n'); click_img(0.11, 0.08); click_img(0.20, 0.08); chk('steps')
key('t'); click_img(0.55, 0.86); wait(0.4); typ('hello'); key('enter'); chk('text')
key('b'); drag_img(0.34, 0.15, 0.52, 0.32); chk('blur')
shot('e03-all-drawn')
key('v'); drag_img(0.18, 0.30, 0.20, 0.41); chk('move')
key('e'); click_img(0.20, 0.08); chk('erase')
click_on('Crop'); wait(0.3); shot('e04-crop-mode')
drag_img(0.0, 0.0, 0.13, 0.15); drag_img(1.0, 1.0, 0.89, 0.90)
drag_img(0.5, 1.0, 0.5, 0.82)                                     # bottom-middle handle
shot('e05-crop-adjusted')
before = state()
key('enter'); wait(0.9); chk('crop'); shot('e06-cropped')
after = state()
check('bottom-middle crop handle can be dragged (not hidden by the buttons)',
      after['image'][1] < before['image'][1] * 0.80, (before['image'], after['image']))
key('p'); drag_img(0.2, 0.4, 0.4, 0.6, 10)
key('ctrl', 'z'); wait(0.3); key('ctrl', 'z'); wait(0.9); chk('undo-crop'); shot('e07-crop-undone')
check('crop undone: full picture back', state()['image'] == before['image'], state()['image'])
for _ in range(12): key('ctrl', 'z')
chk('undo-all'); shot('e08-all-undone')
for _ in range(14): key('ctrl', 'y')
wait(0.6); chk('redo-all'); shot('e09-all-redone')
check('redo all: cropped picture again', state()['image'] == after['image'], state()['image'])
