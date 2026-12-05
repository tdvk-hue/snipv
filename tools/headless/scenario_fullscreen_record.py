# Real-input scenario for tools/headless/run.sh (see docs/ARCHITECTURE.md).
# Records the full screen with sound, stops with the hotkey, and checks the saved file.
# Aims by name (click_on / layout / check), not by screen coordinates.
import sys, os, glob, subprocess
sys.path.insert(0, os.environ['BASE'])
from drv import *
app = start('dark')
# Open a real editor window first so there is an active window on screen
snip(); wait(0.5)
key('super', 'shift', 'r'); wait(2.0)
click_bar('Full screen'); wait(2.0)
shot('f01-fullscreen-recording')
pw_count = subprocess.run(['pgrep', '-c', 'pw-record'], capture_output=True, text=True).stdout.strip()
say('recording:', alive(app), '| pw-record', pw_count)
check('fullscreen recording active with audio recorder', alive(app) and int(pw_count or '0') >= 1, pw_count)
wait(1.5)
key('super', 'shift', 'r'); wait(3.5)
shot('f02-review')
vids = glob.glob(os.environ['HS'] + '/vids/Screencasts/*')
dims = []
for v in vids:
    d = subprocess.run(['ffprobe', '-v', 'error', '-select_streams', 'v', '-show_entries', 'stream=width,height', '-of', 'csv=p=0', v],
                       capture_output=True, text=True).stdout.strip()
    dims.append(d)
    say(os.path.basename(v), d)
check('fullscreen 1920x1080 video recorded and review opened',
      layout()['video'] and '1920,1080' in dims, dims)
# photo overlay open check
key('super', 'shift', 's'); wait(1.5)
shot('f03-photo-overlay')
check('capture layer opens again after a recording', layer_open())
key('esc'); wait(0.4)
check('app alive after fullscreen recording flow', alive(app))
