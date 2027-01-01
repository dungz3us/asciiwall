// asciiwall GNOME Shell extension.
//
// Launches `asciiwall daemon` as a privileged Wayland client, recognizes the
// windows it opens (title "asciiwall@<monitor index>"), and turns them into
// the desktop background: below every other window, on all workspaces,
// covering their monitor, and hidden from the overview, Alt+Tab and the dock.
//
// The daemon is restarted when monitors change or when the asciiwall config
// file changes (e.g. after `asciiwall set`).
//
// Auto-pause: when windows cover every monitor (each one has a window filling
// at least its work area: maximized, fullscreen or just that big) the daemon
// gets SIGUSR1, and SIGUSR2 when the wallpaper shows again. The daemon decides
// whether to actually pause (config `[pause] covered`).

import Gio from 'gi://Gio';
import GLib from 'gi://GLib';
import Meta from 'gi://Meta';

import * as Main from 'resource:///org/gnome/shell/ui/main.js';
import {Extension} from 'resource:///org/gnome/shell/extensions/extension.js';

const TITLE_PREFIX = 'asciiwall@';
const MAX_CRASHES = 5;
const CRASH_WINDOW_US = 60 * 1000 * 1000;
const SIGUSR1 = 10; // covered
const SIGUSR2 = 12; // visible again

export default class AsciiwallExtension extends Extension {
    enable() {
        this._enabled = true;
        this._crashes = [];
        this._windows = new Map(); // Meta.Window -> [signal ids]
        this._timeouts = new Set();
        this._lowerQueued = false;
        this._coverQueued = false;
        this._covered = false;
        // disable() may have dropped a pending restart.
        this._restartId = 0;

        this._displaySignals = [
            global.display.connect('window-created', (_d, win) => this._onWindowCreated(win)),
            global.display.connect('restacked', () => {
                this._queueLower();
                this._queueCoverCheck();
            }),
            global.display.connect('in-fullscreen-changed', () => this._queueCoverCheck()),
            global.display.connect('workareas-changed', () => this._queueCoverCheck()),
        ];
        this._wmSignals = ['size-changed', 'minimize', 'unminimize', 'map', 'destroy',
            'switch-workspace'].map(name =>
            global.window_manager.connect(name, () => this._queueCoverCheck()));
        this._monitorsChangedId = Main.layoutManager.connect('monitors-changed',
            () => this._restartSoon());

        const config = Gio.File.new_build_filenamev(
            [GLib.get_user_config_dir(), 'asciiwall', 'config.toml']);
        this._configMonitor = config.monitor_file(Gio.FileMonitorFlags.WATCH_MOVES, null);
        this._configMonitor.connect('changed', () => this._restartSoon());

        this._start();
    }

    disable() {
        this._enabled = false;
        this._stop();
        for (const id of this._displaySignals)
            global.display.disconnect(id);
        for (const id of this._wmSignals)
            global.window_manager.disconnect(id);
        Main.layoutManager.disconnect(this._monitorsChangedId);
        this._configMonitor.cancel();
        this._configMonitor = null;
        for (const id of this._timeouts)
            GLib.source_remove(id);
        this._timeouts.clear();
    }

    _later(ms, fn) {
        const id = GLib.timeout_add(GLib.PRIORITY_DEFAULT, ms, () => {
            this._timeouts.delete(id);
            fn();
            return GLib.SOURCE_REMOVE;
        });
        this._timeouts.add(id);
        return id;
    }

    _findBinary() {
        const candidates = [
            this.metadata['asciiwall-binary'],
            GLib.find_program_in_path('asciiwall'),
            GLib.build_filenamev([GLib.get_home_dir(), '.local', 'bin', 'asciiwall']),
            GLib.build_filenamev([GLib.get_home_dir(), '.cargo', 'bin', 'asciiwall']),
        ];
        return candidates.find(p => p && GLib.file_test(p, GLib.FileTest.IS_EXECUTABLE)) ?? null;
    }

    _start() {
        if (!this._enabled || this._proc)
            return;
        const binary = this._findBinary();
        if (!binary) {
            console.warn('asciiwall: binary not found; run `asciiwall gnome install` again');
            return;
        }

        const argv = [binary, 'daemon'];
        Main.layoutManager.monitors.forEach((m, i) => {
            argv.push('--monitor', `${i}:${m.width}x${m.height}@${m.x},${m.y}`);
        });

        let client;
        try {
            const launcher = new Gio.SubprocessLauncher({flags: Gio.SubprocessFlags.NONE});
            client = Meta.WaylandClient.new_subprocess(global.context, launcher, argv);
        } catch (e) {
            console.error(`asciiwall: could not start the daemon: ${e.message}`);
            return;
        }
        const proc = client.get_subprocess();
        this._client = client;
        this._proc = proc;
        this._covered = false; // what the new daemon assumes

        proc.wait_async(null, (p, res) => {
            try {
                p.wait_finish(res);
            } catch {}
            if (this._proc !== p)
                return; // stopped on purpose
            this._proc = null;
            this._client = null;
            this._windows.clear();
            // Exit code 0 means "nothing to show" (no wallpaper set).
            if (!this._enabled || p.get_successful())
                return;

            const now = GLib.get_monotonic_time();
            this._crashes = this._crashes.filter(t => now - t < CRASH_WINDOW_US);
            this._crashes.push(now);
            if (this._crashes.length >= MAX_CRASHES) {
                console.error('asciiwall: daemon keeps crashing; not restarting it');
                return;
            }
            this._later(2000, () => this._start());
        });
    }

    _stop() {
        const proc = this._proc;
        this._proc = null;
        this._client = null;
        for (const [win, ids] of this._windows) {
            for (const id of ids)
                win.disconnect(id);
        }
        this._windows.clear();
        proc?.force_exit();
    }

    _restartSoon() {
        if (this._restartId)
            return;
        this._restartId = this._later(300, () => {
            this._restartId = 0;
            this._crashes = [];
            this._stop();
            this._start();
        });
    }

    _onWindowCreated(win) {
        if (!this._client?.owns_window(win))
            return;
        const ids = [
            win.connect('notify::title', () => this._setup(win)),
            win.connect('shown', () => this._setup(win)),
            win.connect('position-changed', () => this._place(win)),
            win.connect('size-changed', () => this._place(win)),
            win.connect('unmanaged', () => this._windows.delete(win)),
        ];
        this._windows.set(win, ids);
        this._setup(win);
    }

    _monitorIndex(win) {
        const title = win.get_title() ?? '';
        if (!title.startsWith(TITLE_PREFIX))
            return -1;
        const index = parseInt(title.slice(TITLE_PREFIX.length), 10);
        return index >= 0 && index < Main.layoutManager.monitors.length ? index : -1;
    }

    _setup(win) {
        if (this._monitorIndex(win) < 0)
            return;
        win.hide_from_window_list();
        win.stick();
        // DESKTOP is the lowest stacking layer (same as Ubuntu's desktop icons).
        win.set_type(Meta.WindowType.DESKTOP);
        win.lower();
        this._place(win);
        this._queueLower();
        this._queueCoverCheck();
    }

    _place(win) {
        const index = this._monitorIndex(win);
        if (index < 0)
            return;
        const m = Main.layoutManager.monitors[index];
        const r = win.get_frame_rect();
        if (r.x !== m.x || r.y !== m.y || r.width !== m.width || r.height !== m.height)
            win.move_resize_frame(false, m.x, m.y, m.width, m.height);
    }

    // Keep wallpaper windows below every other window, including other
    // desktop windows such as Ubuntu's desktop icons (DING). Lowers only when
    // something is actually underneath, so the 'restacked' signal this
    // triggers does not loop.
    _queueLower() {
        if (this._lowerQueued || this._windows.size === 0)
            return;
        this._lowerQueued = true;
        const id = GLib.idle_add(GLib.PRIORITY_DEFAULT_IDLE, () => {
            this._timeouts.delete(id);
            this._lowerQueued = false;
            const stack = global.display.sort_windows_by_stacking(
                global.display.list_all_windows());
            let other = false;
            for (const w of stack) {
                if (!this._windows.has(w))
                    other = true;
                else if (other && this._monitorIndex(w) >= 0)
                    w.lower();
            }
            return GLib.SOURCE_REMOVE;
        });
        this._timeouts.add(id);
    }

    _queueCoverCheck() {
        if (this._coverQueued)
            return;
        this._coverQueued = true;
        const id = GLib.idle_add(GLib.PRIORITY_DEFAULT_IDLE, () => {
            this._timeouts.delete(id);
            this._coverQueued = false;
            this._checkCovered();
            return GLib.SOURCE_REMOVE;
        });
        this._timeouts.add(id);
    }

    // Signals go out only once the daemon has shown a window: by then its
    // handlers are installed (an unhandled SIGUSR1 would kill it).
    _checkCovered() {
        if (!this._proc || this._windows.size === 0)
            return;
        const monitors = Main.layoutManager.monitors;
        const covered = monitors.length > 0 &&
            monitors.every((_m, i) => this._monitorCovered(i));
        if (covered === this._covered)
            return;
        this._covered = covered;
        this._proc.send_signal(covered ? SIGUSR1 : SIGUSR2);
    }

    _monitorCovered(index) {
        const workspace = global.workspace_manager.get_active_workspace();
        const area = Main.layoutManager.getWorkAreaForMonitor(index);
        return global.display.list_all_windows().some(w => {
            if (this._windows.has(w) || w.minimized || !w.showing_on_its_workspace())
                return false;
            if (w.get_window_type() !== Meta.WindowType.NORMAL || w.is_skip_taskbar())
                return false; // desktop icons, docks, panels
            if (w.get_monitor() !== index || !w.located_on_workspace(workspace))
                return false;
            const r = w.get_frame_rect();
            return r.x <= area.x && r.y <= area.y &&
                r.x + r.width >= area.x + area.width &&
                r.y + r.height >= area.y + area.height;
        });
    }
}
