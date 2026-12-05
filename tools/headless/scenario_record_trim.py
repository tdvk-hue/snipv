# Real-input scenario for tools/headless/run.sh (see docs/ARCHITECTURE.md).
# Records an area with sound, stops with the hotkey, trims by dragging both handles, plays,
# saves two trimmed copies (the second must not overwrite the first). Picture-only keys
# must do nothing while the video shows. Aims by name, not by screen coordinates.
import sys, os, subprocess, glob
sys.path.insert(0, os.environ['BASE'])
from drv import *
theme = os.environ.get('THEME', 'dark')
app = start(theme)
key('super', 'shift', 'r'); wait(2.0)
shot(f'{theme}-v01-overlay')
drag(420, 200, 1300, 700); wait(1.0)
shot(f'{theme}-v02-bar')
for i in range(24):
    move(500 + (i % 10) * 70, 300 + (i % 2) * 250, 8)
key('super', 'shift', 'r'); wait(3.5)
check('review opened with the real length known', layout()['video'] and
      any(i['name'].startswith('Saves only the part') for i in layout()['items']))

def track():
    lay = layout(); t = [i for i in lay['items'] if i['name'] == 'trim-track'][0]
    _, wx, wy, _, _, _ = win()
    return (wx + t['x'], wy + t['y'] + t['h'] / 2, t['w'])
tx, ty, tw = track()
drag(tx + 12, ty, tx + tw * 0.38, ty, 10); wait(0.4)        # start handle to the right
drag(tx + tw - 12, ty, tx + tw * 0.82, ty, 8); wait(0.4)   # end handle to the left
shot(f'{theme}-t01-trimmed')
key('p'); key('ctrl', 'z'); key('delete'); key('c'); wait(0.3)   # must do nothing here
key('space'); wait(1.2); shot(f'{theme}-t02-playing')
click_on('Saves only the part'); wait(4.0)
shot(f'{theme}-t03-saved')
click_on('Saves only the part'); wait(3.0)
say('alive:', alive(app))
files = sorted(glob.glob(os.environ['HS'] + '/vids/Screencasts/*'))
durs = {}
for v in files:
    d = subprocess.run(['ffprobe', '-v', 'error', '-show_entries', 'format=duration', '-of', 'csv=p=0', v],
                       capture_output=True, text=True).stdout.strip()
    durs[os.path.basename(v)] = float(d or 0); say(os.path.basename(v), d)
full = max(durs.values())
trimmed = [d for n, d in durs.items() if 'trimmed' in n]
check('two trimmed copies, neither overwritten', len(trimmed) == 2, list(durs))
check('trimmed copies are shorter than the original', all(0.3 < d < full * 0.7 for d in trimmed), durs)

# Edge case 1: very short video (0.15 s) opens cleanly with trim + GIF available
tiny_path = os.path.join(os.environ['HS'], 'vids', 'tiny.mp4')
subprocess.run(['ffmpeg', '-y', '-f', 'lavfi', '-i', 'color=c=blue:s=320x240:d=0.15',
                '-pix_fmt', 'yuv420p', tiny_path], capture_output=True, check=True)
spawn('--open', tiny_path); wait(1.8)
lay = layout()
gif_btn = [i for i in lay['items'] if i['name'].startswith('Saves the selected part')]
check('short 0.15s video opens without locking or failing',
      lay['video'] and lay.get('video_readout') not in ('Reading the video…', 'This video could not be opened')
      and bool(gif_btn) and gif_btn[0]['sensitive'], lay.get('video_readout'))
tx, ty, tw = track()
drag(tx + 12, ty, tx + tw * 0.4, ty, 6); wait(0.2)
check('dragging trim handle on very short video does not crash', alive(app))

# Edge case 2: broken/unreadable video shows clear error and stays locked safely
broken_path = os.path.join(os.environ['HS'], 'vids', 'broken.mp4')
with open(broken_path, 'wb') as bf:
    bf.write(b'not a valid video file')
spawn('--open', broken_path); wait(3.5)
lay = layout()
trim_btn = [i for i in lay['items'] if i['name'].startswith('Saves only the part')]
gif_btn = [i for i in lay['items'] if i['name'].startswith('Saves the selected part')]
check('broken video reports failure and keeps export locked',
      lay['video'] and lay.get('video_readout') == 'This video could not be opened'
      and trim_btn and not trim_btn[0]['sensitive']
      and gif_btn and not gif_btn[0]['sensitive'], lay.get('video_readout'))
say('end:', alive(app))
