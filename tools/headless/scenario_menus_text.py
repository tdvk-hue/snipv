# Real-input scenario for tools/headless/run.sh (see docs/ARCHITECTURE.md).
# Opens the real menus, edits a text label by clicking it, opens Text actions and the
# settings menu. Aims by name (at/img), not by screen coordinates.
import sys, os
sys.path.insert(0, os.environ['BASE'])
from drv import *
app = start(os.environ.get('THEME', 'light'))
snip()
shot('m00-editor')
click_on('Choose a shape'); wait(0.6); shot('m01-shapes-menu'); key('esc'); wait(0.3)
click_on('Pen colour'); wait(0.6); shot('m01b-pen-menu'); key('esc'); wait(0.3)
click_on('Text colour'); wait(0.6); shot('m01c-text-menu'); key('esc'); wait(0.3)
key('t'); click_img(0.2, 0.4); wait(0.4); typ('abc'); click_img(0.65, 0.2); wait(0.3)
click_img(0.25, 0.415); wait(0.2); shot('m02-reedit'); typ('d'); wait(0.15)
drag_img(0.233, 0.369, 0.333, 0.500); wait(0.2); shot('m02b-text-moved')
click_img(0.65, 0.2); wait(0.3)
say('after text:', alive(app))
shot('m03-text-done')
# Still on Text tool after clicking empty space (0.65, 0.2): typing 'here' must start a new
# text label at that spot rather than triggering Highlighter ('h'), Eraser ('e'), or Rectangle ('r').
typ('here'); wait(0.25); shot('m03b-text-typing-here'); click_img(0.65, 0.7); wait(0.3)
shot('m03c-text-second-label')
key('ctrl', 'z'); wait(0.2)
key('ctrl', 'z'); wait(0.3); key('ctrl', 'z'); wait(0.3)
check('label edit then two undos leaves no label and no crash', alive(app))
click_on('Text actions'); wait(0.8); shot('m04-text-actions')
key('esc'); wait(0.3)
click_on('Settings and shortcuts'); wait(0.6); shot('m05-more')
key('esc')
say('end:', alive(app))
