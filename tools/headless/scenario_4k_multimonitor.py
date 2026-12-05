# Real-input scenario for 4K @ 125% scaling and dual monitors.
# Usage:
#   MONITORS="3840x2160" tools/headless/run.sh python3 tools/headless/scenario_4k_multimonitor.py 4k125
#   MONITORS="1920x1080 1280x720" tools/headless/run.sh python3 tools/headless/scenario_4k_multimonitor.py dual
import sys, os, time
sys.path.insert(0, os.environ['BASE'])
from drv import *

mode = sys.argv[1] if len(sys.argv) > 1 else '4k125'
app = start('dark')

if mode == '4k125':
    set_display_scale(1.25)
    # 3840x2160 @ 1.25 = 3072x1728 logical pixels.
    key('super', 'shift', 's'); wait(1.0)
    check('4k125: layer open with no capture window', layer_open() and not windows())
    shot('k4k-layer-open')
    # 400x240 logical drag -> exact 500x300 physical pixels
    prev = latest_saved_snip()
    drag(400, 300, 800, 540, steps=10)
    saved = wait_for_new_snip(prev)
    sz = png_size(saved) if saved else None
    check('4k125: 400x240 logical snip saves as exact 500x300 physical pixels',
          sz == (500, 300), sz)

    # Edge-to-edge drag right up to the far right/bottom logical boundary (3072, 1728).
    # Regression test against Math.round((x + w) * 1.25) overflowing 3840x2160.
    key('super', 'shift', 's'); wait(1.0)
    home()
    drag(2002, 1002, 3072, 1728, steps=10)
    saved2 = wait_for_new_snip(saved)
    sz2 = png_size(saved2) if saved2 else None
    # Clamping against the corner puts start at ~2002 (~1337×907 physical px) with zero overflow.
    check('4k125: bottom-right boundary snip clamped cleanly without overflow',
          sz2 is not None and 1334 <= sz2[0] <= 1340 and 904 <= sz2[1] <= 910, sz2)

    # Fullscreen mode must yield exact 3840x2160 physical pixels.
    home() # re-sync after hitting the clamped screen corner
    key('super', 'shift', 's'); wait(1.0)
    click_bar('Full screen')
    saved3 = wait_for_new_snip(saved2, timeout=10.0)
    sz3 = png_size(saved3) if saved3 and saved3 != saved2 else None
    check('4k125: fullscreen capture is exact 3840x2160 physical pixels',
          sz3 == (3840, 2160), sz3)
    check('4k125: editor visible after captures', has_win('Snippit'))

    # Esc exits cleanly and leaves no grab behind.
    key('super', 'shift', 's'); wait(1.0)
    key('esc'); wait(0.6)
    check('4k125: Esc closes layer cleanly', not layer_open() and alive(app))

elif mode == 'dual':
    # Virtual layout: Meta-0 at 0..1920 x 0..1080, Meta-1 at 1920..3200 x 0..720.
    move(400, 300, steps=4)
    key('super', 'shift', 's'); wait(1.0)
    btns1 = bar_buttons()
    check('dual: bar opens on monitor 1 when cursor is on monitor 1',
          0 <= btns1['Rectangle'][0] < 1920, btns1['Rectangle'])
    drag(200, 200, 500, 400, steps=10); wait(1.5)
    saved1 = latest_saved_snip()
    check('dual: monitor 1 snip is exact 300x200',
          png_size(saved1) == (300, 200) if saved1 else False,
          png_size(saved1) if saved1 else None)

    # Move pointer onto monitor 2 (keep y <= 700 while crossing x = 1920).
    move(2300, 300, steps=10); wait(0.3)
    key('super', 'shift', 's'); wait(1.0)
    shot('kdual-mon2-layer-open')
    btns2 = bar_buttons()
    check('dual: bar opens on monitor 2 when cursor is on monitor 2',
          btns2['Rectangle'][0] >= 1920, btns2['Rectangle'])
    drag(2020, 180, 2320, 380, steps=10); wait(1.5)
    saved2 = latest_saved_snip()
    check('dual: monitor 2 snip is exact 300x200',
          png_size(saved2) == (300, 200) if saved2 else False,
          png_size(saved2) if saved2 else None)

    key('super', 'shift', 's'); wait(1.0)
    key('esc'); wait(0.6)
    check('dual: Esc closes layer cleanly', not layer_open() and alive(app))

say('alive:', alive(app))
