// Test-only helper for tools/headless. Loaded ONLY inside the invisible test Shell
// (run.sh copies it into that session's private extensions folder). It reports where
// windows are, and can maximize/unmaximize/move one, so scenarios can aim clicks by name
// instead of by hard-coded screen coordinates. It is never installed by install.sh.
import Gio from 'gi://Gio';
import GLib from 'gi://GLib';
import Meta from 'gi://Meta';

import {Extension} from 'resource:///org/gnome/shell/extensions/extension.js';

const IFACE = `
<node>
  <interface name="local.SnipV.Test">
    <method name="Windows">
      <arg type="a(siiiib)" direction="out" name="windows"/>
    </method>
    <method name="Maximize">
      <arg type="s" direction="in" name="title"/>
      <arg type="b" direction="in" name="on"/>
    </method>
    <method name="Move">
      <arg type="s" direction="in" name="title"/>
      <arg type="i" direction="in" name="x"/>
      <arg type="i" direction="in" name="y"/>
    </method>
    <method name="Resize">
      <arg type="s" direction="in" name="title"/>
      <arg type="i" direction="in" name="width"/>
      <arg type="i" direction="in" name="height"/>
    </method>
  </interface>
</node>`;

export default class SnippitTestHelper extends Extension {
    enable() {
        this._dbus = Gio.DBusExportedObject.wrapJSObject(IFACE, this);
        this._dbus.export(Gio.DBus.session, '/local/SnipV/Test');
        this._nameId = Gio.bus_own_name(
            Gio.BusType.SESSION, 'local.SnipV.Test', Gio.BusNameOwnerFlags.NONE, null, null, null);
    }

    disable() {
        if (this._nameId)
            Gio.bus_unown_name(this._nameId);
        this._nameId = 0;
        this._dbus?.unexport();
        this._dbus = null;
    }

    _find(title) {
        return global.get_window_actors()
            .map(a => a.meta_window)
            .find(w => w && (w.get_title() ?? '') === title);
    }

    Windows() {
        return global.get_window_actors().map(a => {
            const w = a.meta_window;
            const r = w.get_frame_rect();
            return [w.get_title() ?? '', r.x, r.y, r.width, r.height, w.is_maximized?.() ?? false];
        });
    }

    Maximize(title, on) {
        const w = this._find(title);
        if (!w)
            return;
        if (on) {
            if (w.maximize)
                w.maximize.length === 0 ? w.maximize() : w.maximize(Meta.MaximizeFlags?.BOTH ?? 3);
        } else if (w.unmaximize) {
            w.unmaximize.length === 0 ? w.unmaximize() : w.unmaximize(Meta.MaximizeFlags?.BOTH ?? 3);
        }
    }

    Move(title, x, y) {
        this._find(title)?.move_frame(true, x, y);
    }

    Resize(title, width, height) {
        const w = this._find(title);
        if (!w)
            return;
        const r = w.get_frame_rect();
        w.move_resize_frame(true, r.x, r.y, width, height);
    }
}
