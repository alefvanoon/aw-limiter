/* SPDX-License-Identifier: MPL-2.0 */
"use strict";

// KWin scripts do not expose arbitrary JavaScript methods through D-Bus.
// The daemon exports this bridge; this script initiates every request.
const PROTOCOL_VERSION = 1;
const SERVICE = "org.awlimiter.Desktop";
const OBJECT_PATH = "/org/awlimiter/Desktop";
const INTERFACE = "org.awlimiter.Desktop1";
const MAX_QUEUED_EVENTS = 128;
const DBUS_DEFAULT_CALL_WATCHDOG_MS = 30000;

const scriptSessionId = makeSessionId();
const ownership = Object.create(null);
const attachedWindows = Object.create(null);
let sequence = 0;
let registered = false;
let registrationInFlight = false;
let registrationStartedAt = 0;
let eventInFlight = false;
let eventStartedAt = 0;
let pollInFlight = false;
let pollStartedAt = 0;
let eventQueue = [];
let resyncAfterEvent = false;
let retryTimer = null;

function makeSessionId() {
    // This is a process-local generation ID, not an authentication secret.
    return Date.now().toString(16) + "-" + Math.random().toString(16).slice(2);
}

function makeRequestId() {
    return Date.now().toString(16) + "-" + Math.random().toString(16).slice(2);
}

function asString(value) {
    if (value === undefined || value === null) {
        return null;
    }
    try {
        const result = String(value).trim();
        return result.length === 0 ? null : result;
    } catch (_error) {
        return null;
    }
}

function internalId(window) {
    if (!window) {
        return null;
    }
    try {
        return asString(window.internalId);
    } catch (_error) {
        return null;
    }
}

function windowDto(window) {
    const id = internalId(window);
    if (!window || !id) {
        return null;
    }

    let appId = null;
    let desktopAppId = null;
    let resourceClass = null;
    let resourceName = null;
    let pid = null;
    let minimized = null;
    let focused = false;
    let minimizable = false;
    let closeable = false;

    try { desktopAppId = asString(window.desktopFileName); } catch (_error) { /* unavailable */ }
    try { resourceClass = asString(window.resourceClass); } catch (_error) { /* unavailable */ }
    try { resourceName = asString(window.resourceName); } catch (_error) { /* unavailable */ }
    try {
        const value = Number(window.pid);
        pid = Number.isInteger(value) && value > 0 ? value : null;
    } catch (_error) { /* unavailable */ }
    try { minimized = Boolean(window.minimized); } catch (_error) { /* unavailable */ }
    try { focused = internalId(workspace.activeWindow) === id; } catch (_error) { /* unavailable */ }
    try { minimizable = Boolean(window.minimizable); } catch (_error) { /* unavailable */ }
    try { closeable = Boolean(window.closeable); } catch (_error) { /* unavailable */ }

    appId = desktopAppId || resourceClass;
    return {
        internal_id: id,
        app_id: appId,
        desktop_app_id: desktopAppId,
        class: resourceClass,
        instance: resourceName,
        pid: pid,
        focused: focused,
        minimized: minimized,
        managed_hidden: Boolean(ownership[id] && minimized),
        owner_token: ownership[id] || null,
        minimizable: minimizable,
        closeable: closeable
    };
}

function snapshot() {
    const windows = [];
    let stackingOrder = [];
    try { stackingOrder = workspace.stackingOrder || []; } catch (_error) { /* startup race */ }
    for (let index = 0; index < stackingOrder.length; index += 1) {
        const dto = windowDto(stackingOrder[index]);
        if (dto) {
            windows.push(dto);
        }
    }
    return {
        version: PROTOCOL_VERSION,
        session_id: scriptSessionId,
        sequence: sequence,
        windows: windows
    };
}

function parseBridgeStatus(reply) {
    try {
        return JSON.parse(String(reply));
    } catch (_error) {
        return { status: "error", message: "invalid bridge response" };
    }
}

function scheduleRetry(callback, delay) {
    if (retryTimer) {
        retryTimer.stop();
        retryTimer = null;
    }
    retryTimer = new QTimer();
    retryTimer.setSingleShot(true);
    retryTimer.interval = delay;
    retryTimer.timeout.connect(function () {
        retryTimer = null;
        callback();
    });
    retryTimer.start();
}

function registerBridge() {
    if (registrationInFlight) {
        return;
    }
    registrationInFlight = true;
    registrationStartedAt = Date.now();
    const body = JSON.stringify(snapshot());
    const requestId = makeRequestId();
    callDBus(SERVICE, OBJECT_PATH, INTERFACE, "Register",
        PROTOCOL_VERSION, requestId, scriptSessionId, sequence, body,
        function (reply) {
            registrationInFlight = false;
            const result = parseBridgeStatus(reply);
            if (result.status === "ok") {
                registered = true;
                resyncAfterEvent = false;
                flushEvents();
                pollCommand();
                return;
            }
            registered = false;
            scheduleRetry(registerBridge, result.status === "resync" ? 250 : 1000);
        });
}

function enqueueEvent(event) {
    sequence += 1;
    if (eventQueue.length >= MAX_QUEUED_EVENTS) {
        eventQueue = [];
        resyncAfterEvent = true;
        if (!eventInFlight) {
            registerBridge();
        }
        return;
    }
    eventQueue.push({
        sequence: sequence,
        requestId: makeRequestId(),
        body: JSON.stringify(event)
    });
    flushEvents();
}

function flushEvents() {
    if (!registered || eventInFlight) {
        return;
    }
    if (resyncAfterEvent) {
        resyncAfterEvent = false;
        registered = false;
        registerBridge();
        return;
    }
    const item = eventQueue[0];
    if (!item) {
        return;
    }
    eventInFlight = true;
    eventStartedAt = Date.now();
    callDBus(SERVICE, OBJECT_PATH, INTERFACE, "Event",
        scriptSessionId, item.requestId, item.sequence, item.body,
        function (reply) {
            eventInFlight = false;
            const result = parseBridgeStatus(reply);
            if (result.status === "ok" || result.status === "duplicate") {
                if (eventQueue.length > 0 && eventQueue[0] === item) {
                    eventQueue.shift();
                }
                flushEvents();
                return;
            }
            eventQueue = [];
            registered = false;
            registerBridge();
        });
}

function pollCommand() {
    if (!registered || pollInFlight) {
        return;
    }
    pollInFlight = true;
    pollStartedAt = Date.now();
    const pollId = makeRequestId();
    callDBus(SERVICE, OBJECT_PATH, INTERFACE, "AwaitCommand",
        scriptSessionId, pollId,
        function (reply) {
            pollInFlight = false;
            let result;
            try { result = JSON.parse(String(reply)); } catch (_error) { result = null; }
            if (!result || result.request_id !== pollId) {
                registered = false;
                registerBridge();
                return;
            }
            if (result.kind === "command" && result.command) {
                executeCommand(result.command);
                return;
            }
            if (result.kind === "idle") {
                pollCommand();
                return;
            }
            registered = false;
            registerBridge();
        });
}

function findLiveWindow(id) {
    let windows = [];
    try { windows = workspace.stackingOrder || []; } catch (_error) { return null; }
    for (let index = 0; index < windows.length; index += 1) {
        const window = windows[index];
        if (internalId(window) === id) {
            try {
                if (window.deleted) {
                    return null;
                }
            } catch (_error) { /* older KWin API: internalId is still revalidated */ }
            return window;
        }
    }
    return null;
}

function sameIdentity(expected, actual) {
    if (!expected || !actual) {
        return false;
    }
    let compared = false;
    const fields = ["app_id", "desktop_app_id", "class", "instance"];
    for (let index = 0; index < fields.length; index += 1) {
        const key = fields[index];
        if (expected[key] !== null && expected[key] !== undefined && String(expected[key]).length > 0) {
            compared = true;
            if (actual[key] !== expected[key]) {
                return false;
            }
        }
    }
    if (expected.pid !== null && expected.pid !== undefined) {
        compared = true;
        if (actual.pid !== expected.pid) {
            return false;
        }
    }
    return compared;
}

function commandResult(command, ok, changed, error) {
    return {
        request_id: command.request_id,
        ok: ok,
        changed: Boolean(changed),
        error: error || null
    };
}

function executeCommand(command) {
    let result;
    if (!command || command.version !== PROTOCOL_VERSION || command.session_id !== scriptSessionId) {
        result = commandResult(command || { request_id: "" }, false, false, "stale_session");
        completeCommand(result);
        return;
    }

    const client = findLiveWindow(command.internal_id);
    const liveDto = windowDto(client);
    if (!client || !sameIdentity(command.expected, liveDto)) {
        result = commandResult(command, false, false, "window_identity_changed_or_closed");
        completeCommand(result);
        return;
    }

    try {
        if (command.action === "minimize") {
            if (!liveDto.minimizable) {
                result = commandResult(command, false, false, "window_not_minimizable");
            } else if (client.minimized) {
                const owned = ownership[command.internal_id] === command.owner_token;
                result = commandResult(command, true, owned, null);
            } else {
                client.minimized = true;
                if (!client.minimized) {
                    result = commandResult(command, false, false, "minimize_was_rejected");
                } else {
                    ownership[command.internal_id] = command.owner_token;
                    result = commandResult(command, true, true, null);
                    enqueueEvent({ type: "updated", window: windowDto(client) });
                }
            }
        } else if (command.action === "adopt") {
            const existingOwner = ownership[command.internal_id];
            if (!client.minimized) {
                result = commandResult(command, false, false, "window_not_minimized");
            } else if (existingOwner && existingOwner !== command.owner_token) {
                result = commandResult(command, false, false, "ownership_token_mismatch");
            } else if (existingOwner === command.owner_token) {
                result = commandResult(command, true, false, null);
            } else {
                ownership[command.internal_id] = command.owner_token;
                result = commandResult(command, true, true, null);
                enqueueEvent({ type: "updated", window: windowDto(client) });
            }
        } else if (command.action === "restore") {
            if (!client.minimized && ownership[command.internal_id] !== command.owner_token) {
                // A repeated restore after a completed restore is a harmless
                // no-op. If a user minimized it again, the mismatch below
                // preserves that user action.
                result = commandResult(command, true, false, null);
            } else if (ownership[command.internal_id] !== command.owner_token) {
                result = commandResult(command, false, false, "ownership_token_mismatch");
            } else if (!client.minimized) {
                delete ownership[command.internal_id];
                result = commandResult(command, true, false, null);
            } else {
                client.minimized = false;
                if (client.minimized) {
                    result = commandResult(command, false, false, "restore_was_rejected");
                } else {
                    delete ownership[command.internal_id];
                    result = commandResult(command, true, true, null);
                    enqueueEvent({ type: "updated", window: windowDto(client) });
                }
            }
        } else if (command.action === "close") {
            if (!liveDto.closeable) {
                result = commandResult(command, false, false, "window_not_closeable");
            } else {
                client.closeWindow();
                result = commandResult(command, true, true, null);
            }
        } else {
            result = commandResult(command, false, false, "unsupported_command");
        }
    } catch (_error) {
        result = commandResult(command, false, false, "kwin_operation_failed");
    }
    completeCommand(result);
}

function completeCommand(result) {
    callDBus(SERVICE, OBJECT_PATH, INTERFACE, "Complete",
        scriptSessionId, result.request_id, JSON.stringify(result),
        function (_reply) {
            pollCommand();
        });
}

function attachWindow(window) {
    const id = internalId(window);
    if (!id || attachedWindows[id] === window) {
        return;
    }
    attachedWindows[id] = window;
    const update = function () {
        if (attachedWindows[id] === window) {
            try {
                if (!window.minimized) {
                    delete ownership[id];
                }
            } catch (_error) { /* unavailable */ }
            const dto = windowDto(window);
            if (dto) {
                enqueueEvent({ type: "updated", window: dto });
            }
        }
    };
    try { window.minimizedChanged.connect(update); } catch (_error) { /* unavailable */ }
    try { window.windowClassChanged.connect(update); } catch (_error) { /* unavailable */ }
    try { window.desktopFileNameChanged.connect(update); } catch (_error) { /* unavailable */ }
}

function detachWindow(window) {
    const id = internalId(window);
    if (id) {
        delete attachedWindows[id];
        delete ownership[id];
    }
}

workspace.windowAdded.connect(function (window) {
    attachWindow(window);
    const dto = windowDto(window);
    if (dto) {
        enqueueEvent({ type: "opened", window: dto });
    }
});

workspace.windowRemoved.connect(function (window) {
    const id = internalId(window);
    detachWindow(window);
    if (id) {
        enqueueEvent({ type: "closed", internal_id: id });
    }
});

workspace.windowActivated.connect(function (window) {
    const dto = windowDto(window);
    enqueueEvent({ type: "focus", window: dto });
});

let initialWindows = [];
try { initialWindows = workspace.stackingOrder || []; } catch (_error) { /* startup race */ }
for (let index = 0; index < initialWindows.length; index += 1) {
    attachWindow(initialWindows[index]);
}

const watchdog = new QTimer();
watchdog.interval = 5000;
watchdog.timeout.connect(function () {
    const now = Date.now();
    // callDBus has no per-call timeout parameter. KWin's D-Bus call uses the
    // bus default deadline; this watchdog waits beyond it before replacing a
    // lost callback, so at most one AwaitCommand is outstanding at a time.
    if (registrationInFlight && now - registrationStartedAt > DBUS_DEFAULT_CALL_WATCHDOG_MS) {
        registrationInFlight = false;
    }
    if (eventInFlight && now - eventStartedAt > DBUS_DEFAULT_CALL_WATCHDOG_MS) {
        eventInFlight = false;
        eventQueue = [];
        registered = false;
    }
    if (pollInFlight && now - pollStartedAt > DBUS_DEFAULT_CALL_WATCHDOG_MS) {
        pollInFlight = false;
        registered = false;
    }
    if (!registered) {
        registerBridge();
        return;
    }
    flushEvents();
    pollCommand();
});
watchdog.start();

registerBridge();
