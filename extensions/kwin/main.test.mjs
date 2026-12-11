import assert from "node:assert/strict";
import { readFile } from "node:fs/promises";
import { test } from "node:test";
import vm from "node:vm";

const source = await readFile(new URL("./contents/code/main.js", import.meta.url), "utf8");
const UUID = "a2d4d7fb-32a1-4f4d-8a11-0e571abb1340";

class Signal {
    callbacks = [];

    connect(callback) {
        this.callbacks.push(callback);
    }

    emit(...args) {
        for (const callback of this.callbacks) {
            callback(...args);
        }
    }
}

class FakeTimer {
    timeout = new Signal();
    interval = 0;
    setSingleShot(_value) {}
    start() {}
    stop() {}
}

function client(overrides = {}) {
    let minimized = Boolean(overrides.minimized);
    const result = {
        internalId: UUID,
        desktopFileName: "org.mozilla.firefox",
        resourceClass: "firefox",
        resourceName: "Navigator",
        pid: 4321,
        minimizable: true,
        closeable: true,
        deleted: false,
        minimizedChanged: new Signal(),
        windowClassChanged: new Signal(),
        desktopFileNameChanged: new Signal(),
        closeWindow() { this.closed = true; },
        ...overrides,
    };
    Object.defineProperty(result, "minimized", {
        get() { return minimized; },
        set(value) {
            minimized = Boolean(value);
            result.minimizedChanged.emit();
        },
    });
    return result;
}

function startScript(windows = []) {
    const calls = [];
    const workspace = {
        stackingOrder: windows,
        activeWindow: windows[0] || null,
        windowAdded: new Signal(),
        windowRemoved: new Signal(),
        windowActivated: new Signal(),
    };
    const context = {
        workspace,
        QTimer: FakeTimer,
        Date,
        Math,
        JSON,
        Boolean,
        Number,
        String,
        Object,
        Array,
        console,
        callDBus(service, path, iface, method, ...args) {
            const callback = args.pop();
            calls.push({ service, path, iface, method, args, callback });
        },
    };
    vm.runInNewContext(source, context, { filename: "main.js" });
    return { calls, workspace };
}

function call(calls, method, after = -1) {
    return calls.find((entry, index) => index > after && entry.method === method);
}

test("register sends a versioned snapshot without window titles", () => {
    const window = client({ caption: "private document title" });
    const { calls } = startScript([window]);
    const registration = call(calls, "Register");
    assert.ok(registration);
    const [version, requestId, sessionId, sequence, body] = registration.args;
    assert.equal(version, 1);
    assert.match(requestId, /^[A-Za-z0-9-]+$/);
    assert.match(sessionId, /^[A-Za-z0-9-]+$/);
    assert.equal(sequence, 0);
    const snapshot = JSON.parse(body);
    assert.equal(snapshot.version, 1);
    assert.equal(snapshot.session_id, sessionId);
    assert.equal(snapshot.windows[0].desktop_app_id, "org.mozilla.firefox");
    assert.equal(snapshot.windows[0].class, "firefox");
    assert.equal(Object.hasOwn(snapshot.windows[0], "caption"), false);
    assert.equal(Object.hasOwn(snapshot.windows[0], "title"), false);

    registration.callback(JSON.stringify({ status: "ok" }));
    assert.ok(call(calls, "AwaitCommand"));
});

test("new-window events carry consecutive sequence numbers and serialize the identity", () => {
    const first = client();
    const { calls, workspace } = startScript([first]);
    const registration = call(calls, "Register");
    registration.callback(JSON.stringify({ status: "ok" }));

    const second = client({ internalId: "b361d041-886e-4312-a4d1-bc1a367d8e52" });
    workspace.stackingOrder.push(second);
    workspace.windowAdded.emit(second);
    const event = call(calls, "Event");
    assert.ok(event);
    const [sessionId, requestId, sequence, body] = event.args;
    assert.equal(sessionId, registration.args[2]);
    assert.match(requestId, /^[A-Za-z0-9-]+$/);
    assert.equal(sequence, 1);
    assert.deepEqual(JSON.parse(body), {
        type: "opened",
        window: {
            internal_id: second.internalId,
            app_id: "org.mozilla.firefox",
            desktop_app_id: "org.mozilla.firefox",
            class: "firefox",
            instance: "Navigator",
            pid: 4321,
            focused: false,
            minimized: false,
            managed_hidden: false,
            owner_token: null,
            minimizable: true,
            closeable: true,
        },
    });
});

test("minimize and restore commands revalidate identity and use ownership tokens", () => {
    const window = client();
    const { calls } = startScript([window]);
    const registration = call(calls, "Register");
    const sessionId = registration.args[2];
    registration.callback(JSON.stringify({ status: "ok" }));
    let poll = call(calls, "AwaitCommand");
    const expected = {
        app_id: "org.mozilla.firefox",
        desktop_app_id: "org.mozilla.firefox",
        class: "firefox",
        instance: "Navigator",
        pid: 4321,
    };
    poll.callback(JSON.stringify({
        kind: "command",
        request_id: poll.args[1],
        command: {
            version: 1,
            request_id: "minimize-request-1",
            session_id: sessionId,
            internal_id: UUID,
            expected,
            action: "minimize",
            owner_token: "owner-token-1",
        },
    }));
    let completion = call(calls, "Complete");
    assert.equal(window.minimized, true);
    assert.equal(JSON.parse(completion.args[2]).changed, true);
    completion.callback(JSON.stringify({ status: "ok" }));

    poll = call(calls, "AwaitCommand", calls.indexOf(completion));
    poll.callback(JSON.stringify({
        kind: "command",
        request_id: poll.args[1],
        command: {
            version: 1,
            request_id: "restore-request-1",
            session_id: sessionId,
            internal_id: UUID,
            expected,
            action: "restore",
            owner_token: "owner-token-1",
        },
    }));
    completion = calls.filter((entry) => entry.method === "Complete").at(-1);
    assert.equal(window.minimized, false);
    assert.equal(JSON.parse(completion.args[2]).changed, true);
});

test("script reload recovery adopts only a minimized window before restoring it", () => {
    const window = client({ minimized: true });
    const { calls } = startScript([window]);
    const registration = call(calls, "Register");
    const sessionId = registration.args[2];
    registration.callback(JSON.stringify({ status: "ok" }));
    const expected = {
        app_id: "org.mozilla.firefox",
        desktop_app_id: "org.mozilla.firefox",
        class: "firefox",
        instance: "Navigator",
        pid: 4321,
    };

    const poll = call(calls, "AwaitCommand");
    poll.callback(JSON.stringify({
        kind: "command",
        request_id: poll.args[1],
        command: {
            version: 1,
            request_id: "adopt-request-1",
            session_id: sessionId,
            internal_id: UUID,
            expected,
            action: "adopt",
            owner_token: "owner-token-1",
        },
    }));
    let completion = call(calls, "Complete");
    assert.equal(JSON.parse(completion.args[2]).ok, true);
    assert.equal(JSON.parse(completion.args[2]).changed, true);
    completion.callback(JSON.stringify({ status: "ok" }));

    const nextPoll = call(calls, "AwaitCommand", calls.indexOf(completion));
    nextPoll.callback(JSON.stringify({
        kind: "command",
        request_id: nextPoll.args[1],
        command: {
            version: 1,
            request_id: "restore-request-1",
            session_id: sessionId,
            internal_id: UUID,
            expected,
            action: "restore",
            owner_token: "owner-token-1",
        },
    }));
    completion = calls.filter((entry) => entry.method === "Complete").at(-1);
    assert.equal(JSON.parse(completion.args[2]).ok, true);
    assert.equal(window.minimized, false);
});

test("a mismatched identity is never minimized", () => {
    const window = client();
    const { calls } = startScript([window]);
    const registration = call(calls, "Register");
    registration.callback(JSON.stringify({ status: "ok" }));
    const poll = call(calls, "AwaitCommand");
    poll.callback(JSON.stringify({
        kind: "command",
        request_id: poll.args[1],
        command: {
            version: 1,
            request_id: "minimize-request-2",
            session_id: registration.args[2],
            internal_id: UUID,
            expected: { app_id: "some-other-app", class: null, instance: null, desktop_app_id: null, pid: null },
            action: "minimize",
            owner_token: "owner-token-2",
        },
    }));
    const completion = call(calls, "Complete");
    const result = JSON.parse(completion.args[2]);
    assert.equal(result.ok, false);
    assert.equal(result.error, "window_identity_changed_or_closed");
    assert.equal(window.minimized, false);
});
