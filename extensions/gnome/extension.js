import Gio from 'gi://Gio';
import GLib from 'gi://GLib';
import Meta from 'gi://Meta';
import {Extension} from 'resource:///org/gnome/shell/extensions/extension.js';
import {
    RECEIPT_PROTOCOL_VERSION,
    getSharedReceiptState,
    rememberReceipt,
} from './receipt-state.js';

const BUS_NAME = 'org.awlimiter.Gnome';
const OBJECT_PATH = '/org/awlimiter/Gnome';
const INTERFACE_NAME = 'org.awlimiter.Gnome1';
const PROTOCOL_VERSION = 2;

const DBUS_XML = `
<node>
  <interface name="${INTERFACE_NAME}">
    <method name="GetProtocolVersion">
      <arg type="u" name="version" direction="out"/>
    </method>
    <method name="GetSessionId">
      <arg type="s" name="session_id" direction="out"/>
    </method>
    <method name="ListWindows">
      <arg type="s" name="windows_json" direction="out"/>
    </method>
    <method name="GetFocusedWindow">
      <arg type="s" name="window_json" direction="out"/>
    </method>
    <method name="MinimizeWindow">
      <arg type="s" name="window_id" direction="in"/>
      <arg type="s" name="result_json" direction="out"/>
    </method>
    <method name="RestoreWindow">
      <arg type="s" name="receipt_json" direction="in"/>
      <arg type="s" name="result_json" direction="out"/>
    </method>
    <method name="RequestClose">
      <arg type="s" name="window_id" direction="in"/>
      <arg type="s" name="result_json" direction="out"/>
    </method>
    <method name="RecoverOrphanedRestrictions">
      <arg type="s" name="result_json" direction="out"/>
    </method>
    <signal name="WindowOpened">
      <arg type="s" name="window_json"/>
    </signal>
    <signal name="WindowClosed">
      <arg type="s" name="window_id"/>
    </signal>
    <signal name="FocusChanged">
      <arg type="s" name="window_json"/>
    </signal>
    <signal name="WindowUpdated">
      <arg type="s" name="window_json"/>
    </signal>
  </interface>
</node>`;

class GnomeBridge {
    constructor() {
        this._sharedState = getSharedReceiptState(global, () => GLib.uuid_string_random());
        this._sessionId = this._sharedState.session_id;
        this._tracked = new Map();
        this._receipts = this._sharedState.receipts;
        this._displaySignals = [];
        this._impl = Gio.DBusExportedObject.wrapJSObject(DBUS_XML, this);
        this._connectDisplay();
    }

    GetProtocolVersion() {
        return PROTOCOL_VERSION;
    }

    GetSessionId() {
        return this._sessionId;
    }

    ListWindows() {
        return JSON.stringify(this._listWindows());
    }

    GetFocusedWindow() {
        return JSON.stringify(this._focusedWindow());
    }

    MinimizeWindow(id) {
        return JSON.stringify(this._reply(() => this._minimize(id)));
    }

    RestoreWindow(receiptJson) {
        return JSON.stringify(this._reply(() => this._restore(receiptJson)));
    }

    RequestClose(id) {
        return JSON.stringify(this._reply(() => this._requestClose(id)));
    }

    RecoverOrphanedRestrictions() {
        return JSON.stringify(this._reply(() => ({restored: this._recover()})));
    }

    _reply(action) {
        try {
            return {version: PROTOCOL_VERSION, ok: true, value: action()};
        } catch (error) {
            return {
                version: PROTOCOL_VERSION,
                ok: false,
                error: error.code ?? 'backend_error',
                message: String(error.message ?? error),
            };
        }
    }

    _connectDisplay() {
        this._displaySignals.push(global.display.connect('window-created', (_display, window) => {
            this._trackWindow(window, true);
        }));
        this._displaySignals.push(global.display.connect('focus-window', () => {
            this._emit('FocusChanged', JSON.stringify(this._focusedWindow()));
        }));

        for (const window of this._normalWindows())
            this._trackWindow(window, false);
    }

    _normalWindows() {
        return global.display.get_tab_list(Meta.TabList.NORMAL_ALL, null);
    }

    _windowId(window) {
        try {
            const sequence = window.get_stable_sequence();
            if (!Number.isSafeInteger(sequence) || sequence < 0)
                return null;
            return `gnome:${this._sessionId}:${sequence}`;
        } catch (_error) {
            return null;
        }
    }

    _trackWindow(window, announce) {
        const id = this._windowId(window);
        if (id === null)
            return;
        const existing = this._tracked.get(id);
        if (existing !== undefined) {
            if (!announce)
                existing.announced = true;
            return;
        }

        const signals = [];
        try {
            signals.push(window.connect('unmanaged', () => this._windowClosed(id)));
        } catch (_error) {
            return;
        }

        for (const property of [
            'gtk-application-id',
            'wm-class',
            'wm-class-instance',
            'minimized',
        ]) {
            try {
                if (window.find_property(property) !== null) {
                    signals.push(window.connect(`notify::${property}`, () => {
                        if (this._tracked.get(id)?.announced)
                            this._emit('WindowUpdated', JSON.stringify(this._windowData(window)));
                    }));
                }
            } catch (_error) {
                // Mutter properties vary by version; unsupported properties are omitted.
            }
        }

        this._tracked.set(id, {window, signals, announced: !announce});
        if (announce) {
            GLib.idle_add(GLib.PRIORITY_DEFAULT_IDLE, () => {
                const current = this._tracked.get(id);
                if (current?.window === window && this._normalWindows().includes(window)) {
                    current.announced = true;
                    this._emit('WindowOpened', JSON.stringify(this._windowData(window)));
                }
                return GLib.SOURCE_REMOVE;
            });
        }
    }

    _windowClosed(id) {
        const tracked = this._tracked.get(id);
        if (tracked === undefined)
            return;
        for (const signal of tracked.signals) {
            try {
                tracked.window.disconnect(signal);
            } catch (_error) {
                // The window may already be finalizing.
            }
        }
        this._tracked.delete(id);
        this._receipts.delete(id);
        if (tracked.announced)
            this._emit('WindowClosed', id);
    }

    _windowData(window) {
        let appId = null;
        for (const method of ['get_sandboxed_app_id', 'get_gtk_application_id']) {
            try {
                const value = typeof window[method] === 'function' ? window[method]() : null;
                if (typeof value === 'string' && value.trim() !== '') {
                    appId = value;
                    break;
                }
            } catch (_error) {
                // The app id is optional and not exposed for every window.
            }
        }

        const callString = method => {
            try {
                const value = typeof window[method] === 'function' ? window[method]() : null;
                return typeof value === 'string' && value !== '' ? value : null;
            } catch (_error) {
                return null;
            }
        };
        const callPid = () => {
            try {
                const pid = window.get_pid();
                return Number.isInteger(pid) && pid > 0 ? pid : null;
            } catch (_error) {
                return null;
            }
        };
        const id = this._windowId(window);
        return {
            id,
            app_id: appId,
            class: callString('get_wm_class'),
            instance: callString('get_wm_class_instance'),
            desktop_app_id: appId,
            // Titles can contain private document and website information.
            title: null,
            pid: callPid(),
            workspace: null,
            focused: global.display.focus_window === window,
            minimized: typeof window.minimized === 'boolean' ? window.minimized : null,
            floating: null,
            scratchpad: false,
            managed_hidden: false,
            backend_tag: null,
        };
    }

    _listWindows() {
        const windows = [];
        for (const window of this._normalWindows()) {
            this._trackWindow(window, false);
            const data = this._windowData(window);
            if (data.id !== null)
                windows.push(data);
        }
        return windows;
    }

    _focusedWindow() {
        const focused = global.display.focus_window;
        if (focused === null || !this._normalWindows().includes(focused))
            return null;
        this._trackWindow(focused, false);
        return this._windowData(focused);
    }

    _findWindow(id) {
        if (typeof id !== 'string' || !id.startsWith(`gnome:${this._sessionId}:`))
            throw Object.assign(new Error('window identifier belongs to another GNOME session'), {code: 'invalid_window_id'});
        const sequence = id.slice(`gnome:${this._sessionId}:`.length);
        if (!/^\d+$/.test(sequence))
            throw Object.assign(new Error('window identifier has an invalid sequence'), {code: 'invalid_window_id'});
        const window = this._normalWindows().find(candidate => this._windowId(candidate) === id);
        if (window === undefined)
            throw Object.assign(new Error('window no longer exists'), {code: 'window_gone'});
        return window;
    }

    _minimize(id) {
        const window = this._findWindow(id);
        const previous = this._receipts.get(id);
        const priorMinimized = previous?.prior_minimized ?? Boolean(window.minimized);
        const changed = previous?.changed ?? !priorMinimized;
        const receipt = {
            protocol_version: RECEIPT_PROTOCOL_VERSION,
            session_id: this._sessionId,
            window_id: id,
            prior_minimized: priorMinimized,
            changed,
        };

        // The map lives on the Shell singleton and survives extension reloads
        // within this process. Record ownership before changing window state.
        if (previous === undefined)
            rememberReceipt(this._sharedState, receipt);

        try {
            if (!Boolean(window.minimized)) {
                if (typeof window.can_minimize !== 'function' || !window.can_minimize())
                    throw Object.assign(new Error('Mutter reports that this window cannot be minimized'), {code: 'not_minimizable'});
                window.minimize();
                if (!Boolean(window.minimized))
                    throw Object.assign(new Error('Mutter did not minimize the window'), {code: 'operation_failed'});
            }
        } catch (error) {
            if (previous === undefined)
                this._receipts.delete(id);
            throw error;
        }
        // Keep even no-op receipts: a window already minimized before focus
        // mode must not become restorable by aw-limiter.
        return rememberReceipt(this._sharedState, receipt);
    }

    _restore(receiptJson) {
        let receipt;
        try {
            receipt = JSON.parse(receiptJson);
        } catch (_error) {
            throw Object.assign(new Error('restore receipt is not valid JSON'), {code: 'invalid_receipt'});
        }
        if (receipt?.protocol_version !== RECEIPT_PROTOCOL_VERSION ||
            receipt?.session_id !== this._sessionId ||
            typeof receipt?.window_id !== 'string' ||
            !receipt.window_id.startsWith(`gnome:${this._sessionId}:`) ||
            typeof receipt?.prior_minimized !== 'boolean' ||
            typeof receipt?.changed !== 'boolean') {
            throw Object.assign(new Error('restore receipt does not belong to this GNOME session'), {code: 'invalid_receipt'});
        }

        const owned = this._receipts.get(receipt.window_id);
        if (owned === undefined ||
            owned.protocol_version !== receipt.protocol_version ||
            owned.session_id !== receipt.session_id ||
            owned.prior_minimized !== receipt.prior_minimized ||
            owned.changed !== receipt.changed) {
            throw Object.assign(new Error('restore receipt was not issued by this extension session'), {code: 'invalid_receipt'});
        }
        if (!receipt.changed) {
            this._receipts.delete(receipt.window_id);
            return {restored: false};
        }

        const window = this._findWindow(receipt.window_id);
        // Do not undo a manual user restore that happened while focus mode ran.
        const wasMinimized = Boolean(window.minimized);
        if (!receipt.prior_minimized && wasMinimized)
            window.unminimize();
        this._receipts.delete(receipt.window_id);
        return {restored: !receipt.prior_minimized && wasMinimized};
    }

    _requestClose(id) {
        const window = this._findWindow(id);
        if (typeof window.can_close !== 'function' || !window.can_close())
            throw Object.assign(new Error('Mutter reports that this window cannot be closed'), {code: 'not_closeable'});
        window.delete(global.get_current_time());
        return {requested: true};
    }

    _recover() {
        let restored = 0;
        for (const receipt of [...this._receipts.values()]) {
            try {
                const result = this._restore(JSON.stringify(receipt));
                if (result.restored)
                    restored++;
            } catch (error) {
                if (error.code === 'window_gone') {
                    this._receipts.delete(receipt.window_id);
                } else {
                    logError(error, `aw-limiter could not recover ${receipt.window_id}`);
                }
            }
        }
        return restored;
    }

    _emit(signal, value) {
        if (this._impl === null)
            return;
        this._impl.emit_signal(signal, new GLib.Variant('(s)', [value]));
    }

    export(connection) {
        this._impl.export(connection, OBJECT_PATH);
        // A reload after an extension error must first release windows owned by
        // the previous bridge. Emit updates only after this D-Bus object exists,
        // so the still-running daemon can reapply restrictions that remain active.
        this._recover();
    }

    shutdown() {
        this._recover();
        for (const signal of this._displaySignals)
            global.display.disconnect(signal);
        this._displaySignals = [];
        for (const [id, tracked] of this._tracked) {
            for (const signal of tracked.signals) {
                try {
                    tracked.window.disconnect(signal);
                } catch (_error) {
                    // A closing window may already have released its signals.
                }
            }
            this._tracked.delete(id);
        }
        this._impl.unexport();
        this._impl = null;
    }
}

export default class AwLimiterGnomeExtension extends Extension {
    enable() {
        this._bridge = new GnomeBridge();
        this._ownerId = Gio.bus_own_name(
            Gio.BusType.SESSION,
            BUS_NAME,
            Gio.BusNameOwnerFlags.NONE,
            (connection, _name) => {
                this._bridge?.export(connection);
            },
            () => {},
            () => {
                if (this._bridge !== null) {
                    this._bridge.shutdown();
                    this._bridge = null;
                }
            });
    }

    disable() {
        if (this._bridge !== null) {
            this._bridge.shutdown();
            this._bridge = null;
        }
        if (this._ownerId !== undefined) {
            Gio.bus_unown_name(this._ownerId);
            this._ownerId = undefined;
        }
    }
}
