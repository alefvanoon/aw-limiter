import assert from 'node:assert/strict';
import {readFile} from 'node:fs/promises';
import test from 'node:test';
import vm from 'node:vm';

const source = await readFile(new URL('./service-worker.js', import.meta.url), 'utf8');

async function loadWorker({connectError = false, updateError = false, initialRules = []} = {}) {
  const calls = {alarms: [], updates: [], messages: [], listeners: {}};
  let sessionRules = structuredClone(initialRules);
  const port = {
    onMessage: {addListener: (listener) => { calls.listeners.message = listener; }},
    onDisconnect: {addListener: (listener) => { calls.listeners.disconnect = listener; }},
    postMessage: (message) => calls.messages.push(message),
    disconnect: () => calls.listeners.disconnect?.(),
  };
  const chrome = {
    alarms: {
      clear: async (name) => { calls.alarms.push(['clear', name]); },
      create: (name, options) => calls.alarms.push(['create', name, options]),
      onAlarm: {addListener: (listener) => { calls.listeners.alarm = listener; }},
    },
    declarativeNetRequest: {
      getSessionRules: async () => structuredClone(sessionRules),
      updateSessionRules: async (update) => {
        if (updateError) throw new Error('test rule error');
        calls.updates.push(update);
        const removed = new Set(update.removeRuleIds);
        sessionRules = sessionRules.filter((rule) => !removed.has(rule.id));
        sessionRules.push(...structuredClone(update.addRules));
      },
    },
    runtime: {
      lastError: undefined,
      connectNative: () => {
        if (connectError) throw new Error('native host unavailable');
        return port;
      },
      onStartup: {addListener: () => {}},
      onInstalled: {addListener: () => {}},
    },
  };
  const context = vm.createContext({chrome, console: {error() {}, warn() {}}});
  vm.runInContext(source, context);
  await new Promise((resolve) => setTimeout(resolve, 0));
  return {calls, port};
}

test('acknowledges rules after Brave applies them', async () => {
  const {calls} = await loadWorker();
  calls.listeners.message({
    version: 1,
    revision: 3,
    rules: [{host: 'example.org'}],
  });
  await new Promise((resolve) => setTimeout(resolve, 0));

  assert.equal(calls.updates.length, 1);
  assert.equal(calls.updates[0].addRules[0].condition.urlFilter, '||example.org^');
  assert.deepEqual(JSON.parse(JSON.stringify(calls.messages.at(-1))), {version: 1, revision: 3, error: null});
});

test('reports DNR failures to the daemon', async () => {
  const {calls} = await loadWorker({updateError: true});
  calls.listeners.message({version: 1, revision: 4, rules: [{host: 'example.org'}]});
  await new Promise((resolve) => setTimeout(resolve, 0));

  assert.equal(calls.messages.at(-1).revision, 4);
  assert.match(calls.messages.at(-1).error, /test rule error/);
});

test('block and unblock changes only aw-limiter session rules', async () => {
  const {calls} = await loadWorker({
    initialRules: [
      {id: 42, action: {type: 'block'}},
      {id: 10000, action: {type: 'redirect'}},
    ],
  });

  calls.listeners.message({version: 1, revision: 1, rules: [{host: 'example.org'}]});
  await new Promise((resolve) => setTimeout(resolve, 0));
  calls.listeners.message({version: 1, revision: 2, rules: []});
  await new Promise((resolve) => setTimeout(resolve, 0));

  assert.equal(calls.updates.length, 2);
  assert.deepEqual(
    JSON.parse(JSON.stringify(calls.updates.map((update) => update.removeRuleIds))),
    [[10000], [10000]],
  );
  assert.deepEqual(JSON.parse(JSON.stringify(calls.updates[1].addRules)), []);
  assert.equal(calls.messages.at(-1).revision, 2);
});

test('rejects malformed rules without replacing the active rule set', async () => {
  const {calls} = await loadWorker({initialRules: [{id: 10000, action: {type: 'redirect'}}]});
  calls.listeners.message({version: 1, revision: 5, rules: [{host: 'not a hostname'}]});
  await new Promise((resolve) => setTimeout(resolve, 0));

  assert.equal(calls.updates.length, 0);
  assert.equal(calls.messages.at(-1).revision, 5);
  assert.match(calls.messages.at(-1).error, /Invalid browser rules/);
});

test('disconnect clears only aw-limiter rules and schedules reconnect', async () => {
  const {calls} = await loadWorker({
    initialRules: [
      {id: 42, action: {type: 'block'}},
      {id: 10001, action: {type: 'redirect'}},
    ],
  });
  calls.listeners.disconnect();
  await new Promise((resolve) => setTimeout(resolve, 0));

  assert.deepEqual(
    JSON.parse(JSON.stringify(calls.updates[0].removeRuleIds)),
    [10001],
  );
  assert.deepEqual(JSON.parse(JSON.stringify(calls.updates[0].addRules)), []);
  assert.ok(calls.alarms.some(([action, name]) => action === 'create' && name === 'aw-limiter-reconnect'));
});

test('disconnects on malformed bridge snapshots', async () => {
  const {calls} = await loadWorker();
  calls.listeners.message({version: 2, revision: 1, rules: []});
  await new Promise((resolve) => setTimeout(resolve, 0));

  assert.ok(calls.alarms.some(([action, name]) => action === 'create' && name === 'aw-limiter-reconnect'));
});

test('schedules reconnect after a native host start failure', async () => {
  const {calls} = await loadWorker({connectError: true});
  assert.ok(calls.alarms.some(([action, name]) => action === 'create' && name === 'aw-limiter-reconnect'));
});
