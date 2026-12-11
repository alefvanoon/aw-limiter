import assert from 'node:assert/strict';
import {readFile} from 'node:fs/promises';
import test from 'node:test';
import vm from 'node:vm';

const source = await readFile(new URL('./service-worker.js', import.meta.url), 'utf8');

async function loadWorker({connectError = false, updateError = false} = {}) {
  const calls = {alarms: [], updates: [], messages: [], listeners: {}};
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
      getSessionRules: async () => [],
      updateSessionRules: async (update) => {
        if (updateError) throw new Error('test rule error');
        calls.updates.push(update);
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

test('schedules reconnect after a native host start failure', async () => {
  const {calls} = await loadWorker({connectError: true});
  assert.ok(calls.alarms.some(([action, name]) => action === 'create' && name === 'aw-limiter-reconnect'));
});
