// The capture screen (Win+Shift+S / Win+Shift+R).
//
// It is drawn by the Shell itself, as a layer above everything else on screen, just like
// GNOME's own screenshot tool (js/ui/screenshot.js). By default the screen stays live
// behind the overlay while you pick an area (snapshot taken on release), or it freezes
// immediately when `freeze_on_capture` is enabled in settings or a delayed snip fires;
// Space / the Freeze button toggles live vs. frozen on the spot. No application window is
// opened for this, so nothing animates in, nothing shows up in Alt+Tab or the overview, the
// top bar is covered like any other part of the screen, and it appears on the same frame
// the key is pressed.
//
// This file only does what the compositor must do. What happens with the result (editor,
// clipboard, recording) is the Rust app's job: the picked area is handed over via D-Bus
// actions (or `--shell-snip` / `--shell-record` / `--shell-cancel` if not yet running).

import Clutter from 'gi://Clutter';
import Gio from 'gi://Gio';
import GLib from 'gi://GLib';
import GObject from 'gi://GObject';
import Meta from 'gi://Meta';
import Shell from 'gi://Shell';
import St from 'gi://St';

import * as Main from 'resource:///org/gnome/shell/ui/main.js';

const MIN_SIZE = 6; // smaller drags count as a slip, not a selection
const BAR_TOP = 14;

const HINTS = {
    photo: {
        rectangle: 'Drag to select an area · Space to freeze · Esc to cancel',
        window: 'Click a window to capture it · Space to freeze · Esc to cancel',
        fullscreen: 'Capturing the whole screen',
        freeform: 'Draw around what you want · Space to freeze · Esc to cancel',
    },
    video: {
        rectangle: 'Drag to record an area · Esc to cancel',
        window: 'Click a window to record it · Esc to cancel',
        fullscreen: 'Recording the whole screen',
    },
};

// Same shapes as crates/snipv-ui/src/icons.rs (20 × 20 grid, 1.5 stroke, round caps), so
// the capture bar and the editor look like one product.
const ICONS = {
    camera(cr) {
        poly(cr, [[3.2, 6.6], [6.6, 6.6], [7.8, 4.4], [12.2, 4.4], [13.4, 6.6], [16.8, 6.6], [16.8, 15.6], [3.2, 15.6]], true);
        cr.stroke();
        cr.arc(10, 11, 2.7, 0, 2 * Math.PI);
        cr.stroke();
    },
    video(cr) {
        rounded(cr, 3.0, 5.8, 9.6, 8.4, 1.8);
        poly(cr, [[12.8, 8.4], [17.0, 6.0], [17.0, 14.0], [12.8, 11.6]], true);
        cr.stroke();
    },
    rectangle(cr) {
        rounded(cr, 3.2, 4.8, 13.6, 10.4, 2.0);
        cr.setDash([2.1, 2.5], 0);
        cr.stroke();
        cr.setDash([], 0);
    },
    window(cr) {
        rounded(cr, 3.2, 4.2, 13.6, 11.6, 2.2);
        poly(cr, [[3.4, 7.8], [16.6, 7.8]], false);
        cr.stroke();
    },
    fullscreen(cr) {
        poly(cr, [[3.8, 7.4], [3.8, 3.8], [7.4, 3.8]], false);
        poly(cr, [[12.6, 3.8], [16.2, 3.8], [16.2, 7.4]], false);
        poly(cr, [[16.2, 12.6], [16.2, 16.2], [12.6, 16.2]], false);
        poly(cr, [[7.4, 16.2], [3.8, 16.2], [3.8, 12.6]], false);
        cr.stroke();
    },
    freeform(cr) {
        cr.moveTo(10.2, 3.6);
        cr.curveTo(14.8, 3.4, 17.4, 6.6, 16.4, 9.8);
        cr.curveTo(15.4, 13.0, 11.6, 12.4, 9.8, 14.6);
        cr.curveTo(8.0, 16.8, 3.6, 16.0, 3.6, 11.4);
        cr.curveTo(3.6, 7.2, 5.8, 3.8, 10.2, 3.6);
        cr.closePath();
        cr.setDash([2.1, 2.5], 0);
        cr.stroke();
        cr.setDash([], 0);
    },
    speaker(cr) {
        poly(cr, [[3.6, 8.2], [6.6, 8.2], [10.2, 5.2], [10.2, 14.8], [6.6, 11.8], [3.6, 11.8]], true);
        cr.stroke();
        cr.newSubPath();
        cr.arc(11.6, 10.0, 2.6, -0.8, 0.8);
        cr.newSubPath();
        cr.arc(11.6, 10.0, 4.8, -0.85, 0.85);
        cr.stroke();
    },
    mic(cr) {
        rounded(cr, 7.6, 3.2, 4.8, 8.2, 2.4);
        cr.stroke();
        cr.newSubPath();
        cr.arc(10.0, 9.6, 4.6, 0.1, Math.PI - 0.1);
        cr.stroke();
        poly(cr, [[10.0, 14.2], [10.0, 17.0]], false);
        poly(cr, [[7.2, 17.0], [12.8, 17.0]], false);
        cr.stroke();
    },
    freeze(cr) {
        rounded(cr, 5.2, 4.5, 3.2, 11.0, 1.2);
        cr.stroke();
        rounded(cr, 11.6, 4.5, 3.2, 11.0, 1.2);
        cr.stroke();
    },
    close(cr) {
        poly(cr, [[5.4, 5.4], [14.6, 14.6]], false);
        poly(cr, [[14.6, 5.4], [5.4, 14.6]], false);
        cr.stroke();
    },
};

function poly(cr, pts, close) {
    cr.moveTo(pts[0][0], pts[0][1]);
    for (const [x, y] of pts.slice(1))
        cr.lineTo(x, y);
    if (close)
        cr.closePath();
}

function rounded(cr, x, y, w, h, r) {
    cr.newSubPath();
    cr.arc(x + w - r, y + r, r, -Math.PI / 2, 0);
    cr.arc(x + w - r, y + h - r, r, 0, Math.PI / 2);
    cr.arc(x + r, y + h - r, r, Math.PI / 2, Math.PI);
    cr.arc(x + r, y + r, r, Math.PI, 1.5 * Math.PI);
    cr.closePath();
}

function makeIcon(name) {
    const area = new St.DrawingArea({
        style_class: 'snippit-icon',
        width: 20,
        height: 20,
        y_align: Clutter.ActorAlign.CENTER,
    });
    area.connect('repaint', () => {
        const cr = area.get_context();
        const [w, h] = area.get_surface_size();
        const c = area.get_theme_node().get_foreground_color();
        // Cogl.Color (floats, 0–1) on current Shells, Clutter.Color (bytes) on older ones.
        const f = c.red > 1 || c.green > 1 || c.blue > 1 || c.alpha > 1 ? 255 : 1;
        cr.setSourceRGBA(c.red / f, c.green / f, c.blue / f, c.alpha / f);
        cr.scale(w / 20, h / 20);
        cr.setLineWidth(1.5);
        cr.setLineCap(1); // round
        cr.setLineJoin(1); // round
        ICONS[name](cr);
        cr.$dispose();
    });
    return area;
}

function makeButton(icon, label, tooltip) {
    const box = new St.BoxLayout({style_class: 'snippit-btn-box'});
    box.add_child(makeIcon(icon));
    if (label) {
        box.add_child(new St.Label({
            text: label,
            y_align: Clutter.ActorAlign.CENTER,
        }));
    }
    const btn = new St.Button({
        style_class: label ? 'snippit-btn' : 'snippit-btn snippit-btn-icon',
        child: box,
        can_focus: false,
        accessible_name: tooltip ?? label ?? icon,
    });
    if (btn.set_cursor_type && Clutter.CursorType?.POINTER !== undefined)
        btn.set_cursor_type(Clutter.CursorType.POINTER);
    // Repaint the icon when hover/checked changes its colour.
    btn.connect('style-changed', () => box.get_first_child().queue_repaint());
    return btn;
}

export const CaptureOverlay = GObject.registerClass(
class SnippitCaptureOverlay extends St.Widget {
    /**
     * @param {object} host - the extension: `settings`, `sendSnip(...)`, `sendRecord(...)`,
     *   `sendCancel()`, `runtimeDir`
     */
    _init(host) {
        super._init({
            style_class: 'snippit-overlay',
            reactive: true,
            can_focus: true,
            visible: false,
        });
        this._host = host;
        this._settings = host.settings;
        this._ifaceSettings = new Gio.Settings({schema_id: 'org.gnome.desktop.interface'});
        this._isOpen = false;
        this._destroyed = false;
        this._frozen = false;
        this._togglingFreeze = false;
        this._hiddenSnippitActors = [];
        this._videoRestoreId = 0;
        this._grab = null;
        this._content = null;
        this._scale = 1;
        this._windows = [];
        this._drag = null; // {x0, y0, points?}
        this._hover = null;
        this._viaApp = false;

        this.add_constraint(new Clutter.BindConstraint({
            source: global.stage,
            coordinate: Clutter.BindCoordinate.ALL,
        }));
        // Same layer GNOME's own screenshot tool lives in: above windows, panel and menus.
        this._layer = Main.layoutManager.screenshotUIGroup ?? Main.uiGroup;
        this._layer.add_child(this);

        // The frozen screen.
        this._shot = new St.Widget();
        this._shot.add_constraint(new Clutter.BindConstraint({
            source: this,
            coordinate: Clutter.BindCoordinate.SIZE,
        }));
        this.add_child(this._shot);

        // Four dim panels around the selection (cheap: no repaint while dragging).
        this._dims = [0, 1, 2, 3].map(() => {
            const d = new St.Widget({style_class: 'snippit-dim'});
            this.add_child(d);
            return d;
        });

        // Freeform outline.
        this._path = new St.DrawingArea({visible: false});
        this._path.add_constraint(new Clutter.BindConstraint({
            source: this,
            coordinate: Clutter.BindCoordinate.SIZE,
        }));
        this._path.connect('repaint', () => this._paintPath());
        this.add_child(this._path);

        this._frame = new St.Widget({style_class: 'snippit-frame', visible: false});
        this.add_child(this._frame);
        this._badge = new St.Label({style_class: 'snippit-badge', visible: false});
        this.add_child(this._badge);

        this._buildBar();

        this.connect('button-press-event', (_a, ev) => this._onPress(ev));
        this.connect('motion-event', (_a, ev) => this._onMotion(ev));
        this.connect('button-release-event', (_a, ev) => this._onRelease(ev));
        this.connect('key-press-event', (_a, ev) => this._onKey(ev));
        this.connect('key-release-event', () => Clutter.EVENT_STOP);
        this.connect('scroll-event', () => Clutter.EVENT_STOP);
        this.connect('destroy', () => {
            this._destroyed = true;
            if (this._videoRestoreId) {
                GLib.source_remove(this._videoRestoreId);
                this._videoRestoreId = 0;
            }
            Main.sessionMode.disconnectObject(this);
            Main.layoutManager.disconnectObject(this);
            this._release(true);
        });

        // Never keep the screen frozen or the grab held if the session locks, transitions,
        // or the monitor layout changes while the capture layer is open.
        Main.sessionMode.connectObject('updated', () => {
            if (this._isOpen)
                this.cancel();
        }, this);
        Main.layoutManager.connectObject('monitors-changed', () => {
            if (this._isOpen)
                this.cancel();
        }, this);
    }

    _buildBar() {
        this._bar = new St.BoxLayout({style_class: 'snippit-bar', reactive: true});
        if (this._bar.set_cursor_type && Clutter.CursorType?.DEFAULT !== undefined)
            this._bar.set_cursor_type(Clutter.CursorType.DEFAULT);
        // Note: do NOT swallow press/release here to keep clicks from starting a selection.
        // Stopping the event on the bar cancels the buttons' own click handling (their
        // `clicked` never fires). `_onBar()` filters bar events in the layer's handlers.

        const kindBox = new St.BoxLayout({style_class: 'snippit-seg'});
        this._kindBtns = {
            photo: makeButton('camera', null, 'Take a picture'),
            video: makeButton('video', null, 'Record a video'),
        };
        for (const [kind, btn] of Object.entries(this._kindBtns)) {
            btn.connect('clicked', () => this._setKind(kind));
            kindBox.add_child(btn);
        }
        this._bar.add_child(kindBox);
        this._bar.add_child(new St.Widget({style_class: 'snippit-sep'}));

        this._modeBtns = {
            rectangle: makeButton('rectangle', 'Rectangle'),
            window: makeButton('window', 'Window'),
            fullscreen: makeButton('fullscreen', 'Full screen'),
            freeform: makeButton('freeform', 'Freeform'),
        };
        for (const [mode, btn] of Object.entries(this._modeBtns)) {
            btn.connect('clicked', () => this._setMode(mode, true));
            this._bar.add_child(btn);
        }

        this._audioSep = new St.Widget({style_class: 'snippit-sep'});
        this._bar.add_child(this._audioSep);
        this._sysBtn = makeButton('speaker', null, "Record the PC's sound");
        this._micBtn = makeButton('mic', null, 'Record the microphone');
        this._sysBtn.connect('clicked', () => this._toggleAudio('record-system-audio'));
        this._micBtn.connect('clicked', () => this._toggleAudio('record-mic'));
        this._bar.add_child(this._sysBtn);
        this._bar.add_child(this._micBtn);

        this._freezeSep = new St.Widget({style_class: 'snippit-sep'});
        this._bar.add_child(this._freezeSep);
        this._freezeBtn = makeButton('freeze', null, 'Freeze screen (Space)');
        this._freezeBtn.connect('clicked', () => this._toggleFreeze());
        this._bar.add_child(this._freezeBtn);

        this._bar.add_child(new St.Widget({style_class: 'snippit-sep'}));
        const closeBtn = makeButton('close', null, 'Cancel');
        closeBtn.connect('clicked', () => this.cancel());
        this._bar.add_child(closeBtn);
        this.add_child(this._bar);

        this._hint = new St.Label({style_class: 'snippit-hint'});
        this.add_child(this._hint);

        // Icon-only buttons don't show their own tooltip in St; reflect their plain-English
        // label in the hint pill on hover and restore the mode hint on leave.
        for (const btn of [
            this._kindBtns.photo,
            this._kindBtns.video,
            this._sysBtn,
            this._micBtn,
            this._freezeBtn,
            closeBtn,
        ]) {
            btn.connect('notify::hover', () => {
                if (!this._hint || !this._kind || !this._mode)
                    return;
                this._hint.text = btn.hover
                    ? btn.accessible_name
                    : this._hintText();
            });
        }
    }

    get isOpen() {
        return this._isOpen;
    }

    _nextFrame(ms = 28) {
        return new Promise(resolve => {
            GLib.timeout_add(GLib.PRIORITY_DEFAULT, ms, () => {
                resolve();
                return GLib.SOURCE_REMOVE;
            });
        });
    }

    _hideSnippitActors(viaApp) {
        this._host.clearGlass?.();
        let changed = false;
        for (const actor of global.get_window_actors()) {
            const win = actor.meta_window;
            const appId = win?.get_gtk_application_id?.() || win?.get_wm_class?.() || '';
            if (appId !== 'local.snipv.ui' && win?.get_title?.() !== 'Snippit')
                continue;
            if (!viaApp && actor.visible && !win?.is_hidden?.() &&
                !this._hiddenSnippitActors.includes(actor))
                this._hiddenSnippitActors.push(actor);
            if (viaApp || win?.is_hidden?.() || Main.wm._destroying?.has?.(actor))
                actor.remove_all_transitions();
            if (actor.visible) {
                actor.hide();
                changed = true;
            }
        }
        return changed;
    }

    _restoreSnippitActors() {
        const actors = this._hiddenSnippitActors;
        this._hiddenSnippitActors = [];
        for (const actor of actors) {
            try {
                if (!actor.is_destroyed?.())
                    actor.show();
            } catch {}
        }
    }

    async _captureCleanStage() {
        const wasVisible = this.visible;
        if (wasVisible)
            this.hide();
        const hidNow = this._hideSnippitActors(this._viaApp);
        if (wasVisible || hidNow)
            await this._nextFrame(30);
        const shooter = new Shell.Screenshot();
        const [content, scale] = await shooter.screenshot_stage_to_content();
        if (wasVisible && this._isOpen && !this._destroyed)
            this.show();
        return [content, scale > 0.1 ? scale : 1];
    }

    async _toggleFreeze() {
        if (this._togglingFreeze || !this._isOpen || this._kind !== 'photo')
            return;
        this._togglingFreeze = true;
        try {
            if (this._frozen) {
                this._frozen = false;
                this._content = null;
                this._shot.set_content(null);
                this._check(this._freezeBtn, false);
                this._updateHint();
                this._placeBar();
                return;
            }
            const [content, scale] = await this._captureCleanStage();
            if (this._destroyed || !this._isOpen || this._kind !== 'photo') {
                return;
            }
            this._content = content;
            this._scale = scale;
            this._shot.set_content(content);
            this._frozen = true;
            this._check(this._freezeBtn, true);
            this._updateHint();
            this._placeBar();
        } catch (e) {
            console.warn(`Snippit: could not freeze screen: ${e.message}`);
            if (!this._destroyed && this._isOpen)
                this.show();
        } finally {
            this._togglingFreeze = false;
        }
    }

    /**
     * Shows the capture bar over the live screen (or frozen frame when `freeze` is true).
     *
     * @param {string} kind - 'photo' or 'video'
     * @param {boolean} viaApp - opened by the app's New button (it then wants to know
     *   about a cancel, to bring its window back)
     * @param {boolean} freeze - freeze a screenshot immediately (e.g. delayed menu capture)
     */
    async open(kind, viaApp = false, freeze = false) {
        try {
            await this._open(kind, viaApp, freeze);
        } catch (e) {
            // Whatever goes wrong, never leave the screen frozen behind a broken layer.
            console.warn(`Snippit: capture layer failed: ${e.message}\n${e.stack}`);
            this._release(true);
            if (viaApp)
                this._host.sendCancel();
        }
    }

    async _open(kind, viaApp, freeze = false) {
        if (this._destroyed || this._isOpen)
            return;
        if (this._videoRestoreId) {
            GLib.source_remove(this._videoRestoreId);
            this._videoRestoreId = 0;
        }
        this._isOpen = true;
        this._viaApp = viaApp;
        this._kind = kind === 'video' ? 'video' : 'photo';
        this._frozen = false;
        this._hiddenSnippitActors = [];

        const hidNow = this._hideSnippitActors(viaApp);
        const shouldFreeze = this._kind === 'photo' && (freeze || this._freezeByDefault());
        if (shouldFreeze) {
            try {
                if (hidNow || viaApp)
                    await this._nextFrame(45);
                const shooter = new Shell.Screenshot();
                const [content, scale] = await shooter.screenshot_stage_to_content();
                if (this._destroyed || !this._isOpen) {
                    this._content = null;
                    this._restoreSnippitActors();
                    return;
                }
                this._content = content;
                this._scale = scale > 0.1 ? scale : 1;
                this._shot.set_content(content);
                this._frozen = true;
            } catch (e) {
                console.warn(`Snippit: could not grab the screen: ${e.message}`);
                this._isOpen = false;
                this._content = null;
                this._restoreSnippitActors();
                if (viaApp)
                    this._host.sendCancel();
                return;
            }
        } else {
            this._content = null;
            this._shot.set_content(null);
            const {mon} = this._monitor();
            const stageScale = St.ThemeContext.get_for_stage(global.stage).scale_factor;
            this._scale = mon?.geometry_scale > 0.1
                ? mon.geometry_scale
                : (stageScale > 0.1 ? stageScale : 1);
        }

        this._windows = this._collectWindows();

        // Menus and the overview stay usable in live mode, or freeze with the screen.
        if (this._frozen) {
            Main.layoutManager.emit('system-modal-opened');
            if (Main.overview.visible)
                Main.overview.hide();
        }

        this._layer.get_parent()?.set_child_above_sibling(this._layer, null);
        this._layer.set_child_above_sibling(this, null);

        const grab = Main.pushModal(this, {actionMode: Shell.ActionMode.POPUP});
        // Older Shells can refuse the grab (e.g. another app holds the keyboard); current
        // ones (51) always grant it and have no such check.
        if (grab.get_seat_state && (grab.get_seat_state() & Clutter.GrabState.KEYBOARD) === 0) {
            Main.popModal(grab);
            this._release(true);
            if (viaApp)
                this._host.sendCancel();
            return;
        }
        this._grab = grab;

        const light = this._prefersLight();
        for (const w of [this._bar, this._hint, this._badge]) {
            if (light)
                w.add_style_class_name('snippit-light');
            else
                w.remove_style_class_name('snippit-light');
        }

        this._drag = null;
        this._hover = null;
        let mode = this._settings.get_string('capture-mode');
        if (!(mode in this._modeBtns) || mode === 'fullscreen')
            mode = 'rectangle'; // never auto-fire a full-screen capture on open
        this._applyKind();
        this._setMode(mode, false);
        this._setSelection(null);
        this._bar.opacity = 255;
        this._hint.opacity = 255;
        this._bar.show();
        this._hint.show();
        this.show();
        this.grab_key_focus();
        this._placeBar();
        if (this._mode === 'window')
            this._seedWindowHover();
        // The bar's size is only final after its first layout.
        this._placeLater = GLib.idle_add(GLib.PRIORITY_DEFAULT, () => {
            this._placeLater = 0;
            if (this._isOpen) {
                this._placeBar();
                if (this._mode === 'window')
                    this._seedWindowHover();
            }
            return GLib.SOURCE_REMOVE;
        });
    }

    cancel() {
        if (!this._isOpen)
            return;
        const viaApp = this._viaApp;
        this._release(true);
        if (viaApp)
            this._host.sendCancel();
    }

    /** Hides the layer and gives input back. Safe to call more than once. */
    _release(restoreSnippit = true) {
        if (this._placeLater) {
            GLib.source_remove(this._placeLater);
            this._placeLater = 0;
        }
        if (this._grab) {
            Main.popModal(this._grab);
            this._grab = null;
        }
        this._setCursor('INHERIT');
        this.hide();
        this._shot.set_content(null);
        this._content = null;
        this._frozen = false;
        this._togglingFreeze = false;
        this._check(this._freezeBtn, false);
        this._drag = null;
        this._hover = null;
        this._isOpen = false;
        if (restoreSnippit)
            this._restoreSnippitActors();
    }

    // The pointer shape belongs to the actor on current Shells (as in GNOME's own
    // screenshot tool); older ones set it on the display. Never let this throw.
    _setCursor(name) {
        try {
            if (this.set_cursor_type && Clutter.CursorType?.[name] !== undefined)
                this.set_cursor_type(Clutter.CursorType[name]);
            else if (global.display.set_cursor)
                global.display.set_cursor(Meta.Cursor[name === 'INHERIT' ? 'DEFAULT' : name]);
        } catch {}
    }

    _prefersLight() {
        // The editor's own theme choice wins (Dark / Light / System); fall back to GNOME's.
        try {
            const path = GLib.build_filenamev([GLib.get_user_config_dir(), 'snipv', 'settings.json']);
            const [ok, bytes] = GLib.file_get_contents(path);
            if (ok) {
                const theme = JSON.parse(new TextDecoder().decode(bytes)).theme;
                if (theme === 'light')
                    return true;
                if (theme === 'dark')
                    return false;
            }
        } catch {}
        return this._ifaceSettings.get_string('color-scheme') !== 'prefer-dark';
    }

    _freezeByDefault() {
        try {
            const path = GLib.build_filenamev([GLib.get_user_config_dir(), 'snipv', 'settings.json']);
            const [ok, bytes] = GLib.file_get_contents(path);
            if (ok)
                return JSON.parse(new TextDecoder().decode(bytes)).freeze_on_capture === true;
        } catch {}
        return false;
    }

    _collectWindows() {
        // Topmost first, in stage (logical) coordinates.
        const out = [];
        for (const actor of global.get_window_actors().slice().reverse()) {
            const win = actor.meta_window;
            if (!win || !actor.visible || actor.opacity === 0 ||
                win.is_hidden() || !win.showing_on_its_workspace())
                continue;
            const type = win.get_window_type();
            if (type === Meta.WindowType.DESKTOP || type === Meta.WindowType.DOCK)
                continue;
            const appId = win.get_gtk_application_id?.() || win.get_wm_class?.() || '';
            if (appId === 'local.snipv.ui')
                continue;
            const r = win.get_frame_rect();
            if (r.width > 0 && r.height > 0)
                out.push({x: r.x, y: r.y, w: r.width, h: r.height});
        }
        return out;
    }

    // The layer is bound to the stage's size, but that binding only takes effect at the
    // next layout; the stage itself always knows.
    _stageSize() {
        return [global.stage.width, global.stage.height];
    }

    _monitor() {
        const monitors = Main.layoutManager.monitors;
        if (!monitors || monitors.length === 0)
            return {mon: {x: 0, y: 0, width: global.stage.width, height: global.stage.height, inFullscreen: false}, idx: 0};
        const idx = global.display.get_current_monitor();
        const mon = monitors[idx] ?? Main.layoutManager.primaryMonitor ?? monitors[0];
        const actualIdx = monitors.indexOf(mon);
        return {mon, idx: actualIdx >= 0 ? actualIdx : 0};
    }

    _placeBar() {
        const {mon, idx} = this._monitor();
        const wa = Main.layoutManager.getWorkAreaForMonitor(idx) ?? mon;
        const topY = mon.inFullscreen ? mon.y + BAR_TOP : wa.y + BAR_TOP;
        const [, barW] = this._bar.get_preferred_width(-1);
        const [, barH] = this._bar.get_preferred_height(-1);
        this._bar.set_position(
            Math.round(mon.x + (mon.width - barW) / 2), Math.round(topY));
        const [, hintW] = this._hint.get_preferred_width(-1);
        this._hint.set_position(
            Math.round(mon.x + (mon.width - hintW) / 2), Math.round(topY + barH + 8));
    }

    _seedWindowHover() {
        const [px, py] = global.get_pointer();
        const [bx, by] = this._bar.get_transformed_position();
        const [bw, bh] = this._bar.get_size();
        if (this._bar.visible && px >= bx && px <= bx + bw && py >= by && py <= by + bh)
            return;
        const w = this._windowAt(px, py);
        if (w !== this._hover) {
            this._hover = w;
            this._setSelection(w ? this._clampRect(w.x, w.y, w.x + w.w, w.y + w.h) : null);
        }
    }

    _setKind(kind) {
        if (this._kind === kind)
            return;
        this._kind = kind;
        if (kind === 'video' && this._frozen) {
            this._frozen = false;
            this._content = null;
            this._shot.set_content(null);
        }
        this._applyKind();
        // Freeform exists for pictures only.
        this._setMode(this._mode === 'freeform' && kind === 'video' ? 'rectangle' : this._mode, false);
        this._placeBar();
    }

    _applyKind() {
        const video = this._kind === 'video';
        for (const [kind, btn] of Object.entries(this._kindBtns))
            this._check(btn, kind === this._kind);
        this._modeBtns.freeform.visible = !video;
        for (const w of [this._audioSep, this._sysBtn, this._micBtn])
            w.visible = video;
        for (const w of [this._freezeSep, this._freezeBtn])
            w.visible = !video;
        this._check(this._sysBtn, this._settings.get_boolean('record-system-audio'));
        this._check(this._micBtn, this._settings.get_boolean('record-mic'));
        this._check(this._freezeBtn, this._frozen);
    }

    _toggleAudio(key) {
        this._settings.set_boolean(key, !this._settings.get_boolean(key));
        this._applyKind();
    }

    _check(btn, on) {
        if (on)
            btn.add_style_pseudo_class('checked');
        else
            btn.remove_style_pseudo_class('checked');
    }

    _hintText() {
        if (this._kind === 'photo' && this._frozen && this._mode !== 'fullscreen') {
            if (this._mode === 'window')
                return 'Click a window to capture it · Screen frozen (Space to unfreeze) · Esc to cancel';
            if (this._mode === 'freeform')
                return 'Draw around what you want · Screen frozen (Space to unfreeze) · Esc to cancel';
            return 'Drag to select an area · Screen frozen (Space to unfreeze) · Esc to cancel';
        }
        return HINTS[this._kind]?.[this._mode] ?? '';
    }

    _updateHint() {
        if (this._hint)
            this._hint.text = this._hintText();
    }

    _setMode(mode, byUser) {
        this._mode = mode;
        for (const [m, btn] of Object.entries(this._modeBtns))
            this._check(btn, m === mode);
        this._updateHint();
        this._path.visible = mode === 'freeform';
        this._drag = null;
        this._hover = null;
        this._setSelection(null);
        this._setCursor(mode === 'window' ? 'POINTER' : 'CROSSHAIR');
        if (byUser) {
            this._settings.set_string('capture-mode', mode);
            this._placeBar();
            if (mode === 'fullscreen') {
                // The whole screen: every monitor, like the Print key.
                const [W, H] = this._stageSize();
                this._finish({x: 0, y: 0, w: W, h: H}, null, true);
                return;
            }
            if (mode === 'window')
                this._seedWindowHover();
        }
    }

    /** Edge-rounded physical pixel box clamped to the frozen stage texture. */
    _physRect(rect, content = this._content) {
        const tex = content?.get_texture?.();
        const s = this._scale || 1;
        const texW = tex ? tex.get_width() : Math.max(1, Math.round(global.stage.width * s));
        const texH = tex ? tex.get_height() : Math.max(1, Math.round(global.stage.height * s));
        const x0 = Math.max(0, Math.min(texW - 1, Math.round(rect.x * s)));
        const y0 = Math.max(0, Math.min(texH - 1, Math.round(rect.y * s)));
        const x1 = Math.max(x0 + 1, Math.min(texW, Math.round((rect.x + rect.w) * s)));
        const y1 = Math.max(y0 + 1, Math.min(texH, Math.round((rect.y + rect.h) * s)));
        return {x0, y0, pw: x1 - x0, ph: y1 - y0, scale: s};
    }

    /** Lays the dim panels around `r` (or over everything), and the frame + size badge. */
    _setSelection(r) {
        const [W, H] = this._stageSize();
        const [a, b, c, d] = this._dims;
        if (!r) {
            a.set_position(0, 0);
            a.set_size(W, H);
            for (const x of [b, c, d])
                x.set_size(0, 0);
            this._frame.hide();
            this._badge.hide();
            return;
        }
        a.set_position(0, 0);
        a.set_size(W, r.y);
        b.set_position(0, r.y + r.h);
        b.set_size(W, Math.max(0, H - r.y - r.h));
        c.set_position(0, r.y);
        c.set_size(r.x, r.h);
        d.set_position(r.x + r.w, r.y);
        d.set_size(Math.max(0, W - r.x - r.w), r.h);

        this._frame.set_position(r.x, r.y);
        this._frame.set_size(r.w, r.h);
        this._frame.show();

        const phys = this._physRect(r);
        this._badge.text = `${phys.pw} × ${phys.ph}`;
        const [, bw] = this._badge.get_preferred_width(-1);
        const [, bh] = this._badge.get_preferred_height(-1);
        const by = r.y + r.h + 8 + bh <= H ? r.y + r.h + 8 : Math.max(8, r.y + r.h - bh - 8);
        this._badge.set_position(
            Math.round(Math.max(8, Math.min(r.x + r.w - bw, W - bw - 8))), Math.round(by));
        this._badge.show();
    }

    _clampRect(x0, y0, x1, y1) {
        const [W, H] = this._stageSize();
        const cx = v => Math.max(0, Math.min(Math.round(v), W));
        const cy = v => Math.max(0, Math.min(Math.round(v), H));
        const [ax, bx] = [cx(Math.min(x0, x1)), cx(Math.max(x0, x1))];
        const [ay, by] = [cy(Math.min(y0, y1)), cy(Math.max(y0, y1))];
        return {x: ax, y: ay, w: bx - ax, h: by - ay};
    }

    _windowAt(x, y) {
        return this._windows.find(w =>
            x >= w.x && x < w.x + w.w && y >= w.y && y < w.y + w.h) ?? null;
    }

    /** Is this event on the capture bar (so it belongs to a button, not to a selection)? */
    _onBar(ev) {
        if (!this._bar.visible)
            return false;
        const src = global.stage.get_event_actor(ev);
        return !!src && (src === this._bar || this._bar.contains(src));
    }

    _onPress(ev) {
        if (this._onBar(ev))
            return Clutter.EVENT_PROPAGATE;
        if (ev.get_button() !== 1)
            return Clutter.EVENT_STOP;
        const [x, y] = ev.get_coords();
        if (this._mode === 'window') {
            const w = this._windowAt(x, y);
            if (w) {
                const rect = this._clampRect(w.x, w.y, w.x + w.w, w.y + w.h);
                if (rect.w >= MIN_SIZE && rect.h >= MIN_SIZE)
                    this._finish(rect, null);
            }
            return Clutter.EVENT_STOP;
        }
        this._drag = {x0: x, y0: y, points: this._mode === 'freeform' ? [[x, y]] : null};
        // Hide the bar completely during drags so it cannot catch hover or hits at top-center.
        this._bar.hide();
        this._hint.hide();
        return Clutter.EVENT_STOP;
    }

    _onMotion(ev) {
        const [x, y] = ev.get_coords();
        if (this._mode === 'window' && this._onBar(ev)) {
            // Over the bar: no window is "under" the pointer.
            if (this._hover) {
                this._hover = null;
                this._setSelection(null);
            }
            return Clutter.EVENT_PROPAGATE;
        }
        if (this._mode === 'window') {
            const w = this._windowAt(x, y);
            if (w !== this._hover) {
                this._hover = w;
                this._setSelection(w ? this._clampRect(w.x, w.y, w.x + w.w, w.y + w.h) : null);
            }
            return Clutter.EVENT_STOP;
        }
        if (!this._drag)
            return Clutter.EVENT_PROPAGATE;
        if (this._drag.points) {
            const last = this._drag.points.at(-1);
            if ((x - last[0]) ** 2 + (y - last[1]) ** 2 >= 4) {
                this._drag.points.push([
                    Math.max(0, Math.min(x, this._stageSize()[0])),
                    Math.max(0, Math.min(y, this._stageSize()[1])),
                ]);
                this._path.queue_repaint();
            }
        } else {
            this._setSelection(this._clampRect(this._drag.x0, this._drag.y0, x, y));
        }
        return Clutter.EVENT_STOP;
    }

    _onRelease(ev) {
        if (!this._drag && this._onBar(ev))
            return Clutter.EVENT_PROPAGATE;
        if (ev.get_button() !== 1 || !this._drag)
            return Clutter.EVENT_STOP;
        const [x, y] = ev.get_coords();
        const drag = this._drag;
        this._drag = null;

        let rect, polygon = null;
        if (drag.points) {
            const xs = drag.points.map(p => p[0]);
            const ys = drag.points.map(p => p[1]);
            rect = this._clampRect(Math.min(...xs), Math.min(...ys), Math.max(...xs), Math.max(...ys));
            polygon = drag.points;
        } else {
            rect = this._clampRect(drag.x0, drag.y0, x, y);
        }
        if (rect.w < MIN_SIZE || rect.h < MIN_SIZE || (polygon && polygon.length < 3)) {
            // A slip, not a selection: bring the bar back and let the user try again.
            this._setSelection(null);
            this._path.queue_repaint();
            this._bar.show();
            this._hint.show();
            return Clutter.EVENT_STOP;
        }
        this._finish(rect, polygon);
        return Clutter.EVENT_STOP;
    }

    _onKey(ev) {
        const sym = ev.get_key_symbol();
        if (sym === Clutter.KEY_Escape) {
            this.cancel();
            return Clutter.EVENT_STOP;
        }
        if (sym === Clutter.KEY_space && this._kind === 'photo' && !this._drag) {
            this._toggleFreeze();
            return Clutter.EVENT_STOP;
        }
        return Clutter.EVENT_STOP; // nothing typed here may reach the windows underneath
    }

    _paintPath() {
        const cr = this._path.get_context();
        const pts = this._drag?.points;
        if (pts && pts.length >= 2) {
            for (const [width, r, g, b, a] of [[3.5, 0, 0, 0, 0.38], [1.5, 1, 1, 1, 0.98]]) {
                cr.setLineWidth(width);
                cr.setLineJoin(1);
                cr.setSourceRGBA(r, g, b, a);
                cr.moveTo(pts[0][0], pts[0][1]);
                for (const [px, py] of pts.slice(1))
                    cr.lineTo(px, py);
                cr.stroke();
            }
        }
        cr.$dispose();
    }

    /**
     * The user has chosen. The layer disappears at once; the picture (or the recording
     * request) is handed to the app.
     */
    async _finish(rect, polygon, wholeScreen = false) {
        const kind = this._kind;
        let content = this._content;
        let scale = this._scale;
        const [stageW, stageH] = this._stageSize();
        this._viaApp = false; // from here on the app gets a result, not a cancel

        if (kind === 'video') {
            this._release(false);
            this._videoRestoreId = GLib.timeout_add(GLib.PRIORITY_DEFAULT, 300, () => {
                this._videoRestoreId = 0;
                if (!this._isOpen)
                    this._restoreSnippitActors();
                return GLib.SOURCE_REMOVE;
            });
            const sys = this._settings.get_boolean('record-system-audio');
            const mic = this._settings.get_boolean('record-mic');
            const area = wholeScreen ? [0, 0, 0, 0] : [rect.x, rect.y, rect.w, rect.h];
            this._host.sendRecord(area, sys, mic, stageW, stageH);
            return;
        }

        // Hide the dim overlay (keeping hotkey-hidden Snippit actors hidden if live) before grab.
        this._release(false);
        try {
            if (!content) {
                this._hideSnippitActors(false);
                await this._nextFrame(30);
                const shooter = new Shell.Screenshot();
                [content, scale] = await shooter.screenshot_stage_to_content();
            }
            this._restoreSnippitActors();
            this._scale = scale > 0.1 ? scale : 1;
            const phys = this._physRect(rect, content);
            const dir = GLib.build_filenamev([this._host.runtimeDir, 'stage']);
            GLib.mkdir_with_parents(dir, 0o700);
            const stamp = `${Date.now()}-${Math.floor(Math.random() * 1e6)}`;
            const png = GLib.build_filenamev([dir, `snip-${stamp}.png`]);
            const stream = Gio.MemoryOutputStream.new_resizable();
            const [cx, cy, cw, ch] = wholeScreen
                ? [0, 0, -1, -1]
                : [phys.x0, phys.y0, phys.pw, phys.ph];
            await Shell.Screenshot.composite_to_stream(
                content.get_texture(),
                cx, cy, cw, ch,
                phys.scale,
                null, 0, 0, 1,
                stream);
            stream.close(null);
            GLib.file_set_contents(png, stream.steal_as_bytes().get_data());

            let polyFile = null;
            if (polygon) {
                // Outline in picture pixels, relative to the cut-out's top-left corner.
                const pts = polygon.map(([x, y]) => [
                    Math.max(0, Math.min(phys.pw, Math.round(x * phys.scale) - phys.x0)),
                    Math.max(0, Math.min(phys.ph, Math.round(y * phys.scale) - phys.y0)),
                ]);
                polyFile = GLib.build_filenamev([dir, `snip-${stamp}.json`]);
                GLib.file_set_contents(polyFile, JSON.stringify(pts));
            }
            this._host.sendSnip(png, polyFile);
        } catch (e) {
            this._restoreSnippitActors();
            console.warn(`Snippit: could not save the snip: ${e.message}`);
        }
    }
});
