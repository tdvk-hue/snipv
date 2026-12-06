"""Drives the invisible GNOME Shell: real pointer/keyboard input + screenshots."""
import math, os, shutil, subprocess, sys, time
import gi
gi.require_version('Gio', '2.0')
from gi.repository import Gio, GLib

BUS = Gio.bus_get_sync(Gio.BusType.SESSION, None)
OUT = os.path.join(os.environ['HS'], 'out')
BIN = os.environ['SNIPV_BIN']
BTN_LEFT = 272

def call(dest, path, iface, method, params=None, timeout=8000):
    return BUS.call_sync(dest, path, iface, method, params, None, Gio.DBusCallFlags.NONE, timeout, None)

_sess = call('org.gnome.Mutter.RemoteDesktop', '/org/gnome/Mutter/RemoteDesktop',
             'org.gnome.Mutter.RemoteDesktop', 'CreateSession').unpack()[0]
def rd(method, params=None):
    return call('org.gnome.Mutter.RemoteDesktop', _sess, 'org.gnome.Mutter.RemoteDesktop.Session', method, params)
rd('Start')
_pos = [0.0, 0.0]

def home():
    # Small steps avoid Mutter capping large relative pointer jumps at high resolutions.
    for _ in range(12):
        rd('NotifyPointerMotionRelative', GLib.Variant('(dd)', (-450.0, -450.0)))
    _pos[0] = _pos[1] = 0.0
    time.sleep(0.05)

def move(x, y, steps=None, pause=0.005):
    sx, sy = _pos
    if steps is None:
        steps = max(1, int(math.hypot(x - sx, y - sy) / 40))
    for i in range(1, steps + 1):
        tx = sx + (x - sx) * i / steps
        ty = sy + (y - sy) * i / steps
        rd('NotifyPointerMotionRelative', GLib.Variant('(dd)', (tx - _pos[0], ty - _pos[1])))
        _pos[0], _pos[1] = tx, ty
        if steps > 1:
            time.sleep(pause)
    time.sleep(0.03)

def down(): rd('NotifyPointerButton', GLib.Variant('(ib)', (BTN_LEFT, True))); time.sleep(0.04)
def up(): rd('NotifyPointerButton', GLib.Variant('(ib)', (BTN_LEFT, False))); time.sleep(0.06)
def click(x, y): move(x, y); down(); up()
def dclick(x, y): move(x, y); down(); up(); down(); up()
def drag(x0, y0, x1, y1, steps=14):
    move(x0, y0); down(); move(x1, y1, steps); up()

KS = {'ctrl': 0xffe3, 'shift': 0xffe1, 'alt': 0xffe9, 'super': 0xffeb, 'enter': 0xff0d,
      'esc': 0xff1b, 'delete': 0xffff, 'bksp': 0xff08, 'space': 0x20, 'tab': 0xff09}
def _ks(k): return KS[k] if k in KS else ord(k)
def keydown(k): rd('NotifyKeyboardKeysym', GLib.Variant('(ub)', (_ks(k), True))); time.sleep(0.02)
def keyup(k): rd('NotifyKeyboardKeysym', GLib.Variant('(ub)', (_ks(k), False))); time.sleep(0.02)
def key(*combo):
    for k in combo: keydown(k)
    for k in reversed(combo): keyup(k)
    time.sleep(0.12)
def typ(text):
    for ch in text: key(ch)

def shot(name):
    time.sleep(0.35)
    path = call('local.SnipV.Shell', '/local/SnipV/Shell', 'local.SnipV.Shell', 'CaptureStage').unpack()[0]
    dst = os.path.join(OUT, name + '.png')
    shutil.move(path, dst)
    return dst

def spawn(*args, log='app.log'):
    f = open(os.path.join(OUT, log), 'ab')
    return subprocess.Popen([BIN, *args], stdout=f, stderr=f)

def alive(p): return p.poll() is None
def wait(s): time.sleep(s)
def say(*a): print(*a, flush=True)

def set_theme(theme):
    """Call before spawn(): writes Snippit's settings in the isolated config folder."""
    import json
    d = os.path.join(os.environ['XDG_CONFIG_HOME'], 'snipv')
    os.makedirs(d, exist_ok=True)
    with open(os.path.join(d, 'settings.json'), 'w') as f:
        json.dump({'theme': theme}, f)

def start(theme=None):
    wait(1.0); home(); move(960, 540, 5); key('esc'); wait(0.8)
    if theme: set_theme(theme)
    app = spawn('--background'); wait(1.2)
    return app


# ---------------------------------------------------------------------------------------
# Aiming by name instead of by screen coordinates.
# The app publishes where its controls and the picture are (SNIPV_TEST_LAYOUT), and the
# test-only Shell helper (snippit-test@local) says where the window is on screen.
# ---------------------------------------------------------------------------------------
import json

def windows():
    """[(title, x, y, w, h, maximized)] of every window on the invisible screen."""
    return call('local.SnipV.Test', '/local/SnipV/Test', 'local.SnipV.Test', 'Windows').unpack()[0]

def win(title='Snippit'):
    for w in windows():
        if w[0] == title:
            return w
    raise RuntimeError(f'no window titled {title!r}: {[w[0] for w in windows()]}')

def has_win(title):
    return any(w[0] == title for w in windows())

def layout(title='Snippit'):
    time.sleep(0.4)          # the app refreshes the file every 150 ms
    p = os.environ['SNIPV_TEST_LAYOUT']
    with open(p) as f:
        return json.load(f)

def at(name, title='Snippit'):
    """Screen position of the middle of the control whose tooltip/label starts with `name`."""
    lay = layout(title)
    hits = [i for i in lay['items'] if i['name'].startswith(name)]
    if not hits:
        raise RuntimeError(f'no control named {name!r}: {sorted(i["name"] for i in lay["items"])}')
    i = min(hits, key=lambda i: len(i['name']))
    _, wx, wy, _, _, _ = win(title)
    return (wx + i['x'] + i['w'] / 2, wy + i['y'] + i['h'] / 2)

def img(fx, fy, title='Snippit'):
    """Screen position of a spot on the picture: (0,0) top-left … (1,1) bottom-right."""
    lay = layout()
    _, wx, wy, _, _, _ = win(title)
    r = lay['image']
    dx = max(2.0, min(r['w'] - 2.0, r['w'] * fx)) if r['w'] > 4 else r['w'] * fx
    dy = max(2.0, min(r['h'] - 2.0, r['h'] * fy)) if r['h'] > 4 else r['h'] * fy
    return (wx + r['x'] + dx, wy + r['y'] + dy)

def click_on(name, title='Snippit'): click(*at(name, title))
def click_img(fx, fy): click(*img(fx, fy))
def drag_img(fx0, fy0, fx1, fy1, steps=14):
    a = img(fx0, fy0); b = img(fx1, fy1)
    drag(a[0], a[1], b[0], b[1], steps)

def state():
    """Window size, zoom percent, picture size on screen, maximized, video-or-photo."""
    lay = layout()
    t, x, y, w, h, mx = win()
    return {'win': (w, h), 'pos': (x, y), 'zoom': lay['zoom'], 'video': lay['video'],
            'image': (round(lay['image']['w']), round(lay['image']['h'])), 'maximized': mx}

def maximize(on=True, title='Snippit'):
    call('local.SnipV.Test', '/local/SnipV/Test', 'local.SnipV.Test', 'Maximize',
         GLib.Variant('(sb)', (title, on))); time.sleep(0.6)

def move_win(x, y, title='Snippit'):
    call('local.SnipV.Test', '/local/SnipV/Test', 'local.SnipV.Test', 'Move',
         GLib.Variant('(sii)', (title, x, y))); time.sleep(0.4)

def resize_win(w, h, title='Snippit'):
    call('local.SnipV.Test', '/local/SnipV/Test', 'local.SnipV.Test', 'Resize',
         GLib.Variant('(sii)', (title, w, h))); time.sleep(0.6)

def snip(x0=420, y0=260, x1=1300, y1=800):
    """Win+Shift+S, then drag an area on the frozen screen."""
    key('super', 'shift', 's'); wait(1.5)
    drag(x0, y0, x1, y1); wait(1.5)

def check(label, ok, detail=''):
    say(('PASS ' if ok else 'FAIL ') + label + (f'  [{detail}]' if detail else ''))
    return ok


def bar_buttons():
    """{name: (x, y, w, h)} of the capture bar's buttons (drawn by the Shell, not a window)."""
    rows = call('local.SnipV.Test', '/local/SnipV/Test', 'local.SnipV.Test', 'Controls').unpack()[0]
    return {r[0]: r[1:] for r in rows}

def click_bar(name):
    """Clicks a capture-bar button: 'Rectangle', 'Window', 'Full screen', 'Freeform',
    'Take a picture', 'Record a video', "Record the PC's sound", 'Record the microphone', 'Cancel'."""
    b = bar_buttons()
    if name not in b:
        raise RuntimeError(f'no capture-bar button {name!r}: {sorted(b)}')
    x, y, w, h = b[name]
    click(x + w / 2, y + h / 2); time.sleep(0.3)

def layer_open():
    return 'Cancel' in bar_buttons()

def png_size(path):
    """Exact pixel (width, height) from a PNG file's IHDR header."""
    import struct
    with open(path, 'rb') as f:
        hdr = f.read(24)
    if hdr[:8] != b'\x89PNG\r\n\x1a\n':
        raise ValueError(f'{path} is not a PNG')
    return struct.unpack('>II', hdr[16:24])

def latest_saved_snip():
    """Newest PNG saved in XDG_PICTURES_DIR/Screenshots, if any."""
    import glob
    files = glob.glob(os.path.join(os.environ['XDG_PICTURES_DIR'], 'Screenshots', '*.png'))
    return max(files, key=os.path.getmtime) if files else None

def wait_for_new_snip(prev_path, timeout=8.0):
    """Polls until a newly auto-saved non-empty PNG appears after `prev_path`."""
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        cur = latest_saved_snip()
        if cur and cur != prev_path and os.path.getsize(cur) > 0:
            time.sleep(0.08)
            return cur
        time.sleep(0.12)
    return latest_saved_snip()

def set_display_scale(scale):
    """Changes all headless monitors to `scale` (e.g. 1.25) via Mutter DisplayConfig."""
    res = call('org.gnome.Mutter.DisplayConfig', '/org/gnome/Mutter/DisplayConfig',
               'org.gnome.Mutter.DisplayConfig', 'GetCurrentState')
    serial, monitors, logical, _ = res.unpack()
    new_logical = []
    for i, m in enumerate(monitors):
        conn = m[0][0]
        cur_mode = next(mode[0] for mode in m[1] if mode[6].get('is-current'))
        x, y = (logical[i][0], logical[i][1]) if i < len(logical) else (0, 0)
        new_logical.append((x, y, float(scale), 0, i == 0, [(conn, cur_mode, {})]))
    call('org.gnome.Mutter.DisplayConfig', '/org/gnome/Mutter/DisplayConfig',
         'org.gnome.Mutter.DisplayConfig', 'ApplyMonitorsConfig',
         GLib.Variant('(uua(iiduba(ssa{sv}))a{sv})', (serial, 1, new_logical, {})))
    time.sleep(0.8)
    home()
