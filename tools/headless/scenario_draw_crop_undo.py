# Real-input scenario for tools/headless/run.sh (see docs/ARCHITECTURE.md).
# Prints "alive"/"DEAD" after each step; screenshots land in _work/headless/last/out/.
import sys, os
sys.path.insert(0, os.environ['BASE'])
from drv import *
wait(1.0); home(); move(960, 540, 5); key('esc'); wait(0.8)
app = spawn('--background'); wait(1.2)
key('super', 'shift', 's'); wait(1.5)
drag(420, 260, 1300, 800); wait(1.5)
def chk(tag):
    say(tag, 'alive' if alive(app) else 'DEAD')
# pen stroke (pen is the default tool)
drag(600, 420, 760, 500, 20); chk('pen')
# arrow
key('a'); drag(700, 760, 1000, 640); chk('arrow')
shot('e01-arrow-drawn')
# grab arrow tip handle and move it
drag(1000, 640, 1150, 560); chk('arrow-reshape')
# rectangle with shift (square)
key('r'); keydown('shift'); drag(1150, 330, 1300, 450); keyup('shift'); chk('rect')
# highlighter straight
key('h'); keydown('shift'); drag(560, 600, 900, 612); keyup('shift'); chk('highlighter')
# numbered steps
key('n'); click(620, 340); click(700, 340); chk('steps')
# text
key('t'); click(1000, 760); wait(0.4); typ('hello'); shot('e02-typing'); key('enter'); chk('text')
# blur
key('b'); drag(820, 380, 980, 470); chk('blur')
shot('e03-all-drawn')
# select tool: move the pen stroke
key('v'); drag(680, 460, 700, 520); chk('move')
# eraser on step 2
key('e'); click(700, 340); chk('erase')
# crop
key('c'); wait(0.3); shot('e04-crop-mode')
drag(523, 299, 640, 380); drag(1397, 835, 1300, 780); shot('e05-crop-adjusted')
key('enter'); wait(0.6); chk('crop'); shot('e06-cropped')
# draw on the cropped picture then undo all the way
key('p'); drag(700, 500, 800, 560, 10)
key('ctrl', 'z'); wait(0.3); key('ctrl', 'z'); wait(0.6); chk('undo-crop'); shot('e07-crop-undone')
for _ in range(12): key('ctrl', 'z')
chk('undo-all'); shot('e08-all-undone')
for _ in range(14): key('ctrl', 'y')
chk('redo-all'); shot('e09-all-redone')
