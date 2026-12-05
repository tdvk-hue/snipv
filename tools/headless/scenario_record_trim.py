# Real-input scenario for tools/headless/run.sh (see docs/ARCHITECTURE.md).
# Prints "alive"/"DEAD" after each step; screenshots land in _work/headless/last/out/.
import sys, os, subprocess, glob
sys.path.insert(0, os.environ['BASE'])
from drv import *
theme = os.environ.get('THEME', 'dark')
app = start(theme)
key('super', 'shift', 'r'); wait(2.0)
drag(420, 200, 1300, 700); wait(1.0)
for i in range(24):
    move(500 + (i%10)*70, 300 + (i%2)*250, 8)
key('super', 'shift', 'r'); wait(3.5)
# trim: pull the start handle right and the end handle left
drag(494, 835, 760, 835, 10); wait(0.4)
drag(1230, 835, 1100, 835, 8); wait(0.4)
shot(f'{theme}-t01-trimmed')
# picture-only keys must do nothing here
key('p'); key('ctrl', 'z'); key('delete'); key('c'); wait(0.3)
key('space'); wait(1.2); shot(f'{theme}-t02-playing'); 
click(1382, 873); wait(4.0)
shot(f'{theme}-t03-saved')
click(1382, 873); wait(3.0)      # second save must not overwrite the first
say('alive:', alive(app))
for v in sorted(glob.glob(os.environ['HS'] + '/vids/Screencasts/*')):
    d = subprocess.run(['ffprobe','-v','error','-show_entries','format=duration','-of','csv=p=0',v],capture_output=True,text=True).stdout.strip()
    say(os.path.basename(v), d)
