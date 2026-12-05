"""Drives the invisible GNOME Shell: real pointer/keyboard input + screenshots."""
import os, shutil, subprocess, sys, time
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
    rd('NotifyPointerMotionRelative', GLib.Variant('(dd)', (-6000.0, -6000.0)))
    _pos[0] = _pos[1] = 0.0
    time.sleep(0.05)

def move(x, y, steps=1, pause=0.012):
    sx, sy = _pos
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

def windows():
    return call('local.SnipV.Shell', '/local/SnipV/Shell', 'local.SnipV.Shell', 'CaptureStage').unpack()[2]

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
