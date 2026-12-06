import Gio from 'gi://Gio';
import GLib from 'gi://GLib';
import Meta from 'gi://Meta';
import Shell from 'gi://Shell';
import St from 'gi://St';

import {Extension} from 'resource:///org/gnome/shell/extensions/extension.js';
import * as Main from 'resource:///org/gnome/shell/ui/main.js';

import {Glass} from './glass.js';
import {CaptureOverlay} from './overlay.js';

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
    <method name="BeginCapture">
      <arg type="s" direction="in" name="kind"/>
    </method>
    <method name="SetGlass">
      <arg type="a(dddddd)" direction="in" name="panes"/>
    </method>
    <method name="CopyImage">
      <arg type="s" direction="in" name="png_path"/>
    </method>
    <method name="SetRecordingArea">
      <arg type="i" direction="in" name="x"/>
      <arg type="i" direction="in" name="y"/>
      <arg type="i" direction="in" name="width"/>
      <arg type="i" direction="in" name="height"/>
    </method>
    <method name="ExtensionVersion">
      <arg type="u" direction="out" name="version"/>
    </method>
  </interface>
</node>`;

export default class SnipVBridge extends Extension {
    enable() {
        this._settings = this.getSettings(SCHEMA);
        this._glass = new Glass(this._settings);
        // The capture screen: a Shell layer, not a window (see overlay.js).
        this._overlay = new CaptureOverlay({
            settings: this._settings,
            runtimeDir: GLib.build_filenamev([GLib.get_user_runtime_dir(), 'snipv']),
            clearGlass: () => this._glass?.setRects([]),
            sendSnip: (png, poly) => {
                const payload = poly ? `${png}\n${poly}` : png;
                const args = poly ? ['--shell-snip', png, '--shell-polygon', poly] : ['--shell-snip', png];
                this._activateOrStart('shell-snip', payload, args);
            },
            sendRecord: (area, sys, mic, stageW, stageH) => {
                const nums = [...area, sys ? 1 : 0, mic ? 1 : 0, stageW, stageH];
                this._activateOrStart(
                    'shell-record',
                    nums.join(','),
                    ['--shell-record', ...nums.map(String)],
                );
            },
            sendCancel: () => this._activateOrStart('shell-cancel', null, ['--shell-cancel']),
        });
        this._uiOwner = null;
        this._recArea = null;
        this._recWin = null;
        this._glassWin = null;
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
            // Straight into the capture layer: no round trip through the app, so it is
            // on screen the moment the key is pressed.
            () => this._overlay?.open('photo', false),
        );
        Main.wm.addKeybinding(
            'snipv-video-shortcut',
            this._settings,
            Meta.KeyBindingFlags.IGNORE_AUTOREPEAT,
            Shell.ActionMode.NORMAL | Shell.ActionMode.OVERVIEW,
            () => {
                if (this._recWin)
                    this._activateOrStart('stop-recording', null, ['--capture-video']);
                else
                    this._overlay?.open('video', false);
            },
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
        this._recWin = null;
        this._overlay?.destroy();
        this._overlay = null;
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

    // On Wayland a window is announced before it has told us its app id and title, so a
    // window that cannot be identified yet is looked at again when those arrive.
    _trackWindow(win) {
        if (!win || win._snippitSeen)
            return;
        const identify = () => {
            const id = win.get_gtk_application_id?.() || win.get_wm_class?.() || '';
            const title = win.get_title?.() || '';
            if (id && id !== UI_APP_ID)
                return 'other';
            if (!id || !title)
                return 'unknown';
            return title;
        };
        const settle = () => {
            const what = identify();
            if (what === 'unknown')
                return false;
            win._snippitSeen = true;
            win.disconnectObject(this);
            if (what === 'other')
                return true;
            if (what === 'Snippit Recording') {
                this._parkRecordingBar(win);
                return true;
            }
            this._attachGlass(win);
            win.connectObject('unmanaged', () => this._detachGlass(win), this);
            return true;
        };
        if (settle())
            return;
        win.connectObject(
            'notify::gtk-application-id', () => settle(),
            'notify::wm-class', () => settle(),
            'notify::title', () => settle(),
            'unmanaged', () => win.disconnectObject(this),
            this,
        );
    }

    SetRecordingArea(x, y, width, height) {
        this._recArea = width > 0 && height > 0 ? {x, y, width, height} : null;
    }

    // The recording bar is an ordinary window, and only the compositor can decide where a
    // window goes. Keep it on top, on every workspace, out of the recorded area when there
    // is room, and give keyboard focus back to the window the user was working in.
    _parkRecordingBar(win) {
        this._recWin = win;
        win.connectObject('unmanaged', () => {
            if (this._recWin === win)
                this._recWin = null;
            win.disconnectObject(this);
        }, this);
        const actor = win.get_compositor_private?.();
        if (!actor)
            return;
        const previous = global.display
            .get_tab_list(Meta.TabList.NORMAL, null)
            .find(w => w !== win && (w.get_gtk_application_id?.() ?? '') !== UI_APP_ID);
        const place = () => {
            try {
                win.make_above();
                win.stick();
                const frame = win.get_frame_rect();
                let monIdx = win.get_monitor();
                const area = this._recArea;
                if (area) {
                    const cx = area.x + area.width / 2;
                    const cy = area.y + area.height / 2;
                    const found = Main.layoutManager.monitors.findIndex(m =>
                        cx >= m.x && cx < m.x + m.width && cy >= m.y && cy < m.y + m.height);
                    if (found >= 0)
                        monIdx = found;
                }
                const work = Main.layoutManager.getWorkAreaForMonitor(monIdx);
                const gap = 12;
                let x = work.x + Math.round((work.width - frame.width) / 2);
                let y = work.y + work.height - frame.height - gap;
                if (area) {
                    x = area.x + Math.round((area.width - frame.width) / 2);
                    const below = area.y + area.height + gap;
                    const above = area.y - gap - frame.height;
                    if (below + frame.height <= work.y + work.height)
                        y = below;
                    else if (above >= work.y)
                        y = above;
                }
                x = Math.max(work.x, Math.min(x, work.x + work.width - frame.width));
                y = Math.max(work.y, Math.min(y, work.y + work.height - frame.height));
                win.move_frame(true, x, y);
                if (previous && !previous.minimized)
                    previous.activate(global.get_current_time());
            } catch (e) {
                console.warn(`Snippit: could not place the recording bar: ${e.message}`);
            }
        };
        // Place it as soon as it has a size: right away if it is already drawn, otherwise
        // on its first frame.
        if (win.get_frame_rect().width > 1)
            place();
        actor.connectObject('first-frame', () => place(), this);
    }

    // Frosted glass belongs to the editor window (the one window that reports glass panes).
    _attachGlass(win) {
        if (this._glassWin && this._glassWin !== win)
            this._detachGlass(this._glassWin);
        this._glassWin = win;
        this._glass?.setWindow(win);
        this._watchOnScreen(win);
    }

    // The editor resizes itself to hug the picture (snip, crop, crop undo). A window grows
    // from its top-left corner, so near the right or bottom edge it would end up partly
    // off the screen. If it was fully on screen before it changed size, slide it back in.
    // A window the user deliberately parked half off-screen is left where it is.
    _watchOnScreen(win) {
        const inside = () => {
            try {
                const mon = win.get_monitor();
                if (mon < 0)
                    return false;
                const f = win.get_frame_rect();
                const a = Main.layoutManager.getWorkAreaForMonitor(mon);
                return f.x >= a.x && f.y >= a.y &&
                    f.x + f.width <= a.x + a.width && f.y + f.height <= a.y + a.height;
            } catch {
                return false;
            }
        };
        let wasInside = inside();
        win.connectObject(
            'position-changed', () => {
                wasInside = inside();
            },
            'size-changed', () => {
                try {
                    if (win.is_fullscreen?.() || win.fullscreen ||
                        win.is_maximized?.() || win.maximized_horizontally || win.maximized_vertically)
                        return;
                    const mon = win.get_monitor();
                    if (mon < 0)
                        return;
                    if (wasInside && !inside()) {
                        const f = win.get_frame_rect();
                        const a = Main.layoutManager.getWorkAreaForMonitor(mon);
                        const x = Math.max(a.x, Math.min(f.x, a.x + a.width - f.width));
                        const y = Math.max(a.y, Math.min(f.y, a.y + a.height - f.height));
                        if (x !== f.x || y !== f.y)
                            win.move_frame(true, x, y);
                    }
                    wasInside = inside();
                } catch (e) {
                    console.warn(`Snippit: could not keep the window on screen: ${e.message}`);
                }
            },
            this,
        );
    }

    _detachGlass(win) {
        if (this._glassWin !== win)
            return;
        this._glassWin = null;
        this._glass?.setWindow(null);
        win.disconnectObject(this);
    }

    // The app asks for the capture screen (its New button, after any delay).
    BeginCapture(kind) {
        const freeze = kind === 'photo-freeze';
        const k = kind === 'video' ? 'video' : 'photo';
        this._overlay?.open(k, true, freeze);
    }

    SetGlass(panes) {
        this._glass?.setRects(panes ?? []);
    }

    ExtensionVersion() {
        return 2;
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

            // Retained for tools/headless screenshot verification; hide the overview if open.
            if (Main.overview.visible)
                Main.overview.hide();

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
            if (typeof pngPath !== 'string' || pngPath.length === 0)
                return;
            const outgoingDir = GLib.canonicalize_filename(
                GLib.build_filenamev([this._runtimeDir, 'outgoing']),
                null,
            );
            const canon = GLib.canonicalize_filename(pngPath, null);
            if (!canon.startsWith(`${outgoingDir}/`)) {
                console.warn(`Snippit: rejected CopyImage path outside outgoing dir: ${pngPath}`);
                return;
            }
            const gfile = Gio.File.new_for_path(canon);
            const info = gfile.query_info(
                'standard::type,standard::size,standard::is-symlink',
                Gio.FileQueryInfoFlags.NOFOLLOW_SYMLINKS,
                null,
            );
            if (
                info.get_is_symlink() ||
                info.get_file_type() !== Gio.FileType.REGULAR ||
                info.get_size() <= 8 ||
                info.get_size() > 64 * 1024 * 1024
            ) {
                console.warn(`Snippit: rejected unsafe or oversized CopyImage target: ${pngPath}`);
                return;
            }
            const [ok, data] = GLib.file_get_contents(canon);
            if (!ok || !data || data.length <= 8)
                return;
            // Verify 8-byte PNG signature so arbitrary non-PNG files aren't copied as image/png.
            const sig = [0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A];
            for (let i = 0; i < sig.length; i++) {
                if (data[i] !== sig[i])
                    return;
            }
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

    _activateOrStart(actionName, paramStr, fallbackArgs) {
        if (!this._uiOwner) {
            this._startUi(fallbackArgs);
            return;
        }
        const params = paramStr !== null ? [new GLib.Variant('s', paramStr)] : [];
        Gio.DBus.session.call(
            UI_APP_ID,
            UI_APP_PATH,
            'org.gtk.Actions',
            'Activate',
            new GLib.Variant('(sava{sv})', [actionName, params, {}]),
            null,
            Gio.DBusCallFlags.NONE,
            2000,
            null,
            (conn, res) => {
                try {
                    conn.call_finish(res);
                } catch {
                    this._startUi(fallbackArgs);
                }
            },
        );
    }

    _startUi(args) {
        // SNIPV_BIN lets the test tool (tools/headless) run the freshly built app.
        const bin = GLib.getenv('SNIPV_BIN') ??
            GLib.build_filenamev([GLib.get_home_dir(), '.local', 'bin', 'snipv']);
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
