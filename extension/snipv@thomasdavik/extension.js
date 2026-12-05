import Gio from 'gi://Gio';
import GLib from 'gi://GLib';
import Meta from 'gi://Meta';
import Shell from 'gi://Shell';
import St from 'gi://St';

import {Extension} from 'resource:///org/gnome/shell/extensions/extension.js';
import * as Main from 'resource:///org/gnome/shell/ui/main.js';

import {Glass} from './glass.js';

Gio._promisify(Shell.Screenshot.prototype, 'screenshot_stage_to_content');
Gio._promisify(Shell.Screenshot, 'composite_to_stream');

const BUS_NAME = 'local.SnipV.Shell';
const OBJECT_PATH = '/local/SnipV/Shell';
const UI_APP_ID = 'local.snipv.ui';
const UI_APP_PATH = '/local/snipv/ui';
const SCHEMA = 'org.gnome.shell.extensions.snipv';
const PREWARM_DELAY_S = 2;

const IFACE = `
<node>
  <interface name="local.SnipV.Shell">
    <method name="CaptureStage">
      <arg type="s" direction="out" name="png_path"/>
      <arg type="d" direction="out" name="scale"/>
      <arg type="a(iiiiss)" direction="out" name="windows"/>
    </method>
    <method name="SetGlass">
      <arg type="a(dddddd)" direction="in" name="panes"/>
    </method>
    <method name="CopyImage">
      <arg type="s" direction="in" name="png_path"/>
    </method>
  </interface>
</node>`;

export default class SnipVBridge extends Extension {
    enable() {
        this._settings = this.getSettings(SCHEMA);
        this._glass = new Glass(this._settings);
        this._uiOwner = null;
        this._prewarmId = 0;
        this._seq = 0;

        this._runtimeDir = GLib.build_filenamev([GLib.get_user_runtime_dir(), 'snipv']);
        this._stageDir = GLib.build_filenamev([this._runtimeDir, 'stage']);
        GLib.mkdir_with_parents(this._stageDir, 0o700);

        this._dbus = Gio.DBusExportedObject.wrapJSObject(IFACE, this);
        this._dbus.export(Gio.DBus.session, OBJECT_PATH);
        this._nameId = Gio.bus_own_name(
            Gio.BusType.SESSION,
            BUS_NAME,
            Gio.BusNameOwnerFlags.NONE,
            null, null, null,
        );

        this._watchId = Gio.bus_watch_name(
            Gio.BusType.SESSION,
            UI_APP_ID,
            Gio.BusNameWatcherFlags.NONE,
            (_c, _name, owner) => {
                this._uiOwner = owner;
            },
            () => {
                this._uiOwner = null;
                this._glass?.setRects([]);
            },
        );

        global.display.connectObject(
            'window-created', (_d, win) => this._trackWindow(win),
            this,
        );
        global.get_window_actors().forEach(a => this._trackWindow(a.meta_window));

        Main.wm.addKeybinding(
            'snipv-capture-shortcut',
            this._settings,
            Meta.KeyBindingFlags.IGNORE_AUTOREPEAT,
            Shell.ActionMode.NORMAL | Shell.ActionMode.OVERVIEW,
            () => this._launchCapture(),
        );
        Main.wm.addKeybinding(
            'snipv-video-shortcut',
            this._settings,
            Meta.KeyBindingFlags.IGNORE_AUTOREPEAT,
            Shell.ActionMode.NORMAL | Shell.ActionMode.OVERVIEW,
            () => this._startUi(['--capture-video']),
        );
        this._clearFallbackCustomShortcut();

        if (!this._prewarmed) {
            this._prewarmId = GLib.timeout_add_seconds(GLib.PRIORITY_LOW, PREWARM_DELAY_S, () => {
                this._prewarmed = true;
                this._prewarmId = 0;
                if (this._settings?.get_boolean('keep-resident'))
                    this._startUi(['--background']);
                return GLib.SOURCE_REMOVE;
            });
        }
    }

    disable() {
        Main.wm.removeKeybinding('snipv-capture-shortcut');
        Main.wm.removeKeybinding('snipv-video-shortcut');
        if (this._prewarmId) {
            GLib.source_remove(this._prewarmId);
            this._prewarmId = 0;
        }
        global.display.disconnectObject(this);
        global.get_window_actors().forEach(a => a.meta_window.disconnectObject(this));
        this._glass?.destroy();
        this._glass = null;
        if (this._watchId) {
            Gio.bus_unwatch_name(this._watchId);
            this._watchId = 0;
        }
        if (this._nameId) {
            Gio.bus_unown_name(this._nameId);
            this._nameId = 0;
        }
        if (this._dbus) {
            this._dbus.unexport();
            this._dbus = null;
        }
        this._settings = null;
    }

    _trackWindow(win) {
        if (!win)
            return;
        const id = win.get_gtk_application_id?.() ?? win.get_wm_class?.() ?? '';
        if (id !== UI_APP_ID)
            return;
        const title = win.get_title?.() ?? '';
        if (title === 'Snippit Capture')
            return;
        this._attachGlass(win);
        win.connectObject('unmanaged', () => this._glass?.detach(win), this);
    }

    _attachGlass(win) {
        const actor = win.get_compositor_private?.();
        if (actor && this._glass)
            this._glass.attach(win, actor);
    }

    SetGlass(panes) {
        this._glass?.setRects(panes ?? []);
    }

    async CaptureStageAsync(_params, invocation) {
        try {
            const shooter = new Shell.Screenshot();
            const [content, scale] = await shooter.screenshot_stage_to_content();
            const texture = content.get_texture();
            const effScale = scale > 0.1 ? scale : 1.0;

            GLib.mkdir_with_parents(this._stageDir, 0o700);
            const pngPath = GLib.build_filenamev([
                this._stageDir,
                `stage-${Date.now()}-${++this._seq}.png`,
            ]);
            const stream = Gio.MemoryOutputStream.new_resizable();
            await Shell.Screenshot.composite_to_stream(
                texture,
                0, 0, -1, -1,
                effScale,
                null, 0, 0, 1,
                stream,
            );
            stream.close(null);
            const bytes = stream.steal_as_bytes();
            GLib.file_set_contents(pngPath, bytes.get_data());

            const windows = [];
            const actors = global.get_window_actors().slice().reverse();
            for (const actor of actors) {
                const win = actor.meta_window;
                if (!win || !actor.visible)
                    continue;
                if (win.is_hidden() || !win.showing_on_its_workspace())
                    continue;
                const wtype = win.get_window_type();
                if (wtype === Meta.WindowType.DESKTOP || wtype === Meta.WindowType.DOCK)
                    continue;
                const appId = win.get_gtk_application_id?.() ?? win.get_wm_class?.() ?? '';
                if (appId === UI_APP_ID)
                    continue;
                const r = win.get_frame_rect();
                if (r.width <= 0 || r.height <= 0)
                    continue;
                windows.push([
                    Math.round(r.x * effScale),
                    Math.round(r.y * effScale),
                    Math.round(r.width * effScale),
                    Math.round(r.height * effScale),
                    win.get_title() ?? '',
                    appId,
                ]);
            }

            invocation.return_value(
                new GLib.Variant('(sda(iiiiss))', [pngPath, effScale, windows]),
            );
        } catch (e) {
            invocation.return_error_literal(
                Gio.IOErrorEnum,
                Gio.IOErrorEnum.FAILED,
                `CaptureStage failed: ${e.message}`,
            );
        }
    }

    CopyImage(pngPath) {
        try {
            const [ok, data] = GLib.file_get_contents(pngPath);
            if (!ok || !data || data.length === 0)
                return;
            const bytes = GLib.Bytes.new(data);
            St.Clipboard.get_default().set_content(
                St.ClipboardType.CLIPBOARD,
                'image/png',
                bytes,
            );
        } catch (e) {
            console.warn(`Snippit: CopyImage failed: ${e.message}`);
        }
    }

    _launchCapture() {
        if (this._uiOwner) {
            Gio.DBus.session.call(
                UI_APP_ID,
                UI_APP_PATH,
                'org.freedesktop.Application',
                'Activate',
                new GLib.Variant('(a{sv})', [{}]),
                null,
                Gio.DBusCallFlags.NONE,
                1000,
                null,
                null,
            );
            return;
        }
        this._startUi(['--capture']);
    }

    _startUi(args) {
        const bin = GLib.build_filenamev([GLib.get_home_dir(), '.local', 'bin', 'snipv']);
        if (!GLib.file_test(bin, GLib.FileTest.IS_EXECUTABLE))
            return;
        try {
            const proc = Gio.Subprocess.new([bin, ...args], Gio.SubprocessFlags.NONE);
            proc.wait_async(null, null);
        } catch (e) {
            console.warn(`Snippit: failed to launch snipv: ${e.message}`);
        }
    }

    _clearFallbackCustomShortcut() {
        const kb = '/org/gnome/settings-daemon/plugins/media-keys/custom-keybindings/snipv/';
        const media = new Gio.Settings({schema_id: 'org.gnome.settings-daemon.plugins.media-keys'});
        const list = media.get_strv('custom-keybindings');
        if (list.includes(kb)) {
            media.set_strv('custom-keybindings', list.filter(x => x !== kb));
            for (const key of ['name', 'command', 'binding']) {
                try {
                    const s = new Gio.Settings({
                        schema_id: 'org.gnome.settings-daemon.plugins.media-keys.custom-keybinding',
                        path: kb,
                    });
                    s.reset(key);
                } catch {}
            }
        }
    }
}
