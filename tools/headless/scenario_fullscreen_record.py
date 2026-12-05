# Real-input scenario for tools/headless/run.sh (see docs/ARCHITECTURE.md).
# Prints "alive"/"DEAD" after each step; screenshots land in _work/headless/last/out/.
import sys, os, glob, subprocess
sys.path.insert(0, os.environ['BASE'])
from drv import *
app = start('dark')
# an ordinary window on screen, so Window mode has something to pick
sample = os.path.join(os.environ['REPO'], '_work/screens/final/editor-light.png')
if os.path.exists(sample):
    spawn('--open', sample); wait(1.5)
key('super', 'shift', 'r'); wait(2.0)
click(1044, 43); wait(2.0)                 # "Full screen" in the video bar
shot('f01-fullscreen-recording')
say('recording:', alive(app), '| pw-record', subprocess.run(['pgrep','-c','pw-record'],capture_output=True,text=True).stdout.strip())
wait(1.5)
key('super', 'shift', 'r'); wait(3.5)
shot('f02-review')
vids = glob.glob(os.environ['HS'] + '/vids/Screencasts/*')
for v in vids:
    say(os.path.basename(v), subprocess.run(['ffprobe','-v','error','-select_streams','v','-show_entries','stream=width,height','-of','csv=p=0',v],capture_output=True,text=True).stdout.strip())
# photo, Window mode
key('super', 'shift', 's'); wait(1.5)
shot('f03-photo-overlay')
say('end:', alive(app))
