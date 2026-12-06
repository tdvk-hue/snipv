# Real-input scenario for tools/headless/run.sh (see docs/ARCHITECTURE.md).
# The window hugs the picture: after a snip, a crop, a crop undo/redo, a second snip, and
# when switching between a video and a picture. Also: manual resize, maximized, near an edge.
import sys, os
sys.path.insert(0, os.environ['BASE'])
from drv import *
app = start(os.environ.get('THEME', 'dark'))

def crop(moves, name):
    click_on('Crop'); wait(0.4)
    for m in moves:
        drag_img(*m); wait(0.2)
    key('enter'); wait(0.9)
    st = state(); say(name, st); shot(name); return st

def onscreen(st):
    (x, y), (w, h) = st['pos'], st['win']
    return x >= 0 and y >= 0 and x + w <= 1920 and y + h <= 1080

snip(); base = state(); say('fresh', base); shot('w01-fresh')
check('fresh snip shown at 100 %', base['zoom'] == 100, base['zoom'])

a = crop([(0.5, 0.0, 0.5, 0.42), (0.5, 1.0, 0.5, 0.58)], 'w02-banner')
check('banner: window got shorter', a['win'][1] < base['win'][1] - 100, a['win'])
check('banner: picture not shrunk', a['zoom'] >= 100, a['zoom'])
key('ctrl', 'z'); wait(0.9); u = state()
check('undo banner: same window as before', u['win'] == base['win'] and u['image'] == base['image'], u)

b = crop([(0.0, 0.5, 0.42, 0.5), (1.0, 0.5, 0.58, 0.5)], 'w03-tall-strip')
check('tall strip: picture not shrunk', b['zoom'] >= 100, b['zoom'])
key('ctrl', 'z'); wait(0.9)

c = crop([(0.0, 0.0, 0.4, 0.35), (1.0, 1.0, 0.6, 0.65)], 'w04-small-square')
check('small square: picture not shrunk', c['zoom'] >= 100, c['zoom'])
key('ctrl', 'z'); wait(0.6); key('ctrl', 'y'); wait(0.9); r = state()
check('redo: same as right after cropping', r['win'] == c['win'] and r['image'] == c['image'], r)
key('ctrl', 'z'); wait(0.9)

snip(600, 300, 1000, 520); d = state(); say('second snip', d); shot('w05-second-snip')
check('second snip while open: window refits', d['win'] != base['win'], d['win'])

# The user resizes the window by hand: that size is theirs. A crop and its undo keep it
# (the picture just fills it); only a brand-new snip hugs again.
snip(); resize_win(1500, 950); wait(0.6); m0 = state(); say('hand-resized', m0)
m = crop([(0.0, 0.0, 0.3, 0.3)], 'w06-crop-after-hand-resize')
check('hand-sized window kept after crop', m['win'] == m0['win'], m['win'])
check('crop stays crisp at 100 % native DPI in hand-sized window', m['zoom'] == 100, m['zoom'])
key('ctrl', 'z'); wait(0.9); m2 = state(); say('undo after hand-resize', m2); shot('w07-undo-after-hand-resize')
check('hand-sized window kept after undo', m2['win'] == m0['win'], m2['win'])
snip(); m3 = state()
check('a new snip hugs again', m3['win'] == base['win'], m3['win'])

# Maximized: never resized behind the user's back
maximize(True); mx = state(); say('maximized', mx)
mc = crop([(0.0, 0.0, 0.4, 0.4)], 'w08-crop-maximized')
check('maximized stays maximized after crop', mc['maximized'], mc)
key('ctrl', 'z'); wait(0.9); check('maximized stays maximized after undo', state()['maximized'])
maximize(False); un = state(); say('unmaximized', un); shot('w09-unmaximized')

# Near the bottom-right corner: growing back on undo must not push it off the screen
snip(); crop([(0.0, 0.0, 0.5, 0.5)], 'w10-small-before-move')
move_win(960, 600); wait(0.4)   # small window is fully on screen here; the full-size one would not be
key('ctrl', 'z'); wait(1.0); e = state(); say('grown near edge', e); shot('w11-grown-near-edge')
check('window still fully on screen after growing', onscreen(e), e)

# Window parked intentionally half off-screen: undo must leave it where the user parked it
snip(); crop([(0.0, 0.0, 0.5, 0.5)], 'w11b-small-for-parked')
move_win(1450, 640); wait(0.4)
key('ctrl', 'z'); wait(1.0); pk = state(); say('parked off-screen after undo', pk)
check('window parked half off-screen is left where user put it', pk['pos'][0] >= 1400, pk)

# Fast undo right after cropping (while window size is still settling): must restore base size
snip(); click_on('Crop'); wait(0.3); drag_img(0.0, 0.0, 0.35, 0.35); wait(0.1)
key('enter'); wait(0.12); key('ctrl', 'z'); wait(0.9); fu = state()
check('fast Ctrl+Z right after crop still restores window size', fu['win'] == base['win'], fu)

# Small picture, then a recording: the review must not be squeezed into the small window
snip(700, 400, 900, 480); s = state(); say('tiny snip', s)
key('super', 'shift', 'r'); wait(2.0); drag(420, 200, 1300, 700); wait(2.0)
key('super', 'shift', 'r'); wait(3.5); v = state(); say('video', v); shot('w12-video-after-tiny')
check('video review has room', v['video'] and v['win'][0] >= 1000 and v['win'][1] >= 640, v['win'])
snip(); p = state(); say('photo after video', p); shot('w13-photo-after-video')
check('photo after video: back to a picture that hugs', (not p['video']) and p['image'] == base['image'], p)
say('alive:', alive(app))
