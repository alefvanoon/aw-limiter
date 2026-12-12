import assert from 'node:assert/strict';
import {readFile} from 'node:fs/promises';
import test from 'node:test';
import vm from 'node:vm';

const source = await readFile(new URL('./service-worker.js', import.meta.url), 'utf8');
const manifest = JSON.parse(await readFile(new URL('./manifest.json', import.meta.url), 'utf8'));

test('declares the permissions and content script needed for open-tab enforcement', () => {
  assert.ok(manifest.permissions.includes('scripting'));
  assert.deepEqual(manifest.content_scripts, [{
    matches: ['<all_urls>'],
    js: ['content-script.js'],
    run_at: 'document_start',
  }]);
});

async function loadWorker({
  connectError = false,
  updateError = false,
  failNextCleanup = false,
  rejectAddRules = false,
  initialRules = [],
  openTabs = [],
  missingReceiverTabIds = [],
  scriptError = false,
  tabMessageDelayMs = 0,
} = {}) {
  const calls = {alarms: [], updates: [], messages: [], tabMessages: [], tabQueries: [], scriptInjections: [], listeners: {}};
  let sessionRules = structuredClone(initialRules);
  const injectedTabs = new Set();
  const tabs = structuredClone(openTabs);
  let inFlightTabMessages = 0;
  let maxInFlightTabMessages = 0;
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
        if (failNextCleanup && !update.addRules.length) {
          failNextCleanup = false;
          throw new Error('temporary cleanup failure');
        }
        if (updateError || (rejectAddRules && update.addRules.length > 0)) throw new Error('test rule error');
        calls.updates.push(update);
        const removed = new Set(update.removeRuleIds);
        sessionRules = sessionRules.filter((rule) => !removed.has(rule.id));
        sessionRules.push(...structuredClone(update.addRules));
      },
    },
    tabs: {
      query: async (filter) => {
        calls.tabQueries.push(structuredClone(filter));
        return structuredClone(tabs.filter((tab) => /^https?:/.test(tab.url ?? '')));
      },
      sendMessage: async (tabId, message) => {
        calls.tabMessages.push({tabId, message: structuredClone(message)});
        inFlightTabMessages += 1;
        maxInFlightTabMessages = Math.max(maxInFlightTabMessages, inFlightTabMessages);
        try {
          if (tabMessageDelayMs > 0) {
            await new Promise((resolve) => setTimeout(resolve, tabMessageDelayMs));
          }
          if (missingReceiverTabIds.includes(tabId) && !injectedTabs.has(tabId)) {
            throw new Error('Could not establish connection. Receiving end does not exist.');
          }
        } finally {
          inFlightTabMessages -= 1;
        }
      },
      get: async (tabId) => structuredClone(tabs.find((tab) => tab.id === tabId) ?? null),
      onUpdated: {addListener: (listener) => { calls.listeners.updated = listener; }},
    },
    scripting: {
      executeScript: async (details) => {
        calls.scriptInjections.push(structuredClone(details));
        if (scriptError) throw new Error('script injection denied');
        injectedTabs.add(details.target.tabId);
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
  const context = vm.createContext({chrome, URL, console: {error() {}, warn() {}}});
  vm.runInContext(source, context);
  await new Promise((resolve) => setTimeout(resolve, 0));
  return {
    calls,
    port,
    sessionRules: () => structuredClone(sessionRules),
    maxInFlightTabMessages: () => maxInFlightTabMessages,
  };
}

async function waitFor(predicate) {
  for (let attempt = 0; attempt < 100; attempt += 1) {
    if (predicate()) return;
    await new Promise((resolve) => setTimeout(resolve, 1));
  }
  assert.fail('timed out waiting for browser bridge operation');
}

test('cleanup retries after disconnect without clearing a newer snapshot', async () => {
  for (const reconnect of [false, true]) {
    const {calls, sessionRules} = await loadWorker({failNextCleanup: true, initialRules: [{id: 10000}]});
    calls.listeners.disconnect();
    await waitFor(() => calls.alarms.some(([op, name]) => op === 'create' && name === 'aw-limiter-cleanup'));
    if (reconnect) {
      calls.listeners.alarm({name: 'aw-limiter-reconnect'});
      calls.listeners.message({version: 1, revision: 5, rules: [{host: 'example.org'}]});
      await waitFor(() => calls.messages.at(-1)?.revision === 5);
    }
    calls.listeners.alarm({name: 'aw-limiter-cleanup'});
    await new Promise(resolve => setTimeout(resolve, 0));
    assert.equal(sessionRules().length, reconnect ? 2 : 0);
  }
});

test('absolute DNS names match both open tabs and new navigations', async () => {
  const {calls} = await loadWorker({openTabs: [{id: 1, url: 'https://docs.Example.org./'}]});
  calls.listeners.message({version: 1, revision: 1, rules: [{host: 'example.org'}]});
  await waitFor(() => calls.messages.at(-1)?.revision === 1);
  assert.equal(calls.tabMessages[0].message.blocked, true);
  assert.equal(calls.updates[0].addRules[1].condition.urlFilter, '||example.org.^');
});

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

test('covers already-open matching pages, including subdomains, without sending page URLs', async () => {
  const {calls} = await loadWorker({openTabs: [
    {id: 11, url: 'https://example.org/form?draft=private'},
    {id: 12, url: 'https://docs.example.org/read'},
    {id: 13, url: 'https://notexample.org/'},
  ]});
  calls.listeners.message({version: 1, revision: 6, rules: [{host: 'example.org'}]});
  await new Promise((resolve) => setTimeout(resolve, 0));

  assert.deepEqual(calls.tabQueries[0].url, ['http://*/*', 'https://*/*']);
  assert.deepEqual(
    calls.tabMessages.map(({tabId, message}) => [tabId, message.blocked, message.hostname]),
    [
      [11, true, 'example.org'],
      [12, true, 'docs.example.org'],
      [13, false, undefined],
    ],
  );
  assert.ok(calls.tabMessages.every(({message}) => !JSON.stringify(message).includes('/form?draft=private')));
  assert.equal(Object.hasOwn(calls.tabMessages[2].message, 'hostname'), false);
  assert.equal(calls.messages.at(-1).error, null);
});

test('bounds concurrent work while reconciling many open tabs', async () => {
  const openTabs = Array.from({length: 41}, (_, index) => ({
    id: index + 1,
    url: `https://site-${index}.example.org/`,
  }));
  const {calls, maxInFlightTabMessages} = await loadWorker({openTabs, tabMessageDelayMs: 2});
  calls.listeners.message({version: 1, revision: 61, rules: [{host: 'example.org'}]});
  await waitFor(() => calls.messages.length === 2);

  assert.equal(calls.tabMessages.length, openTabs.length);
  assert.ok(maxInFlightTabMessages() > 1);
  assert.ok(maxInFlightTabMessages() <= 16);
  assert.equal(calls.messages.at(-1).error, null);
});

test('injects the blocker into an existing tab without a content script', async () => {
  const {calls} = await loadWorker({
    openTabs: [{id: 21, url: 'https://example.org/already-open'}],
    missingReceiverTabIds: [21],
  });
  calls.listeners.message({version: 1, revision: 7, rules: [{host: 'example.org'}]});
  await new Promise((resolve) => setTimeout(resolve, 0));

  assert.deepEqual(calls.scriptInjections, [{
    target: {tabId: 21, frameIds: [0]},
    files: ['content-script.js'],
  }]);
  assert.equal(calls.tabMessages.length, 2);
  assert.equal(calls.tabMessages.at(-1).message.blocked, true);
  assert.equal(calls.messages.at(-1).error, null);
});

test('reapplies current policy when a tab finishes navigating', async () => {
  const {calls} = await loadWorker();
  calls.listeners.message({version: 1, revision: 9, rules: [{host: 'example.org'}]});
  await new Promise((resolve) => setTimeout(resolve, 0));

  calls.listeners.updated(51, {status: 'complete'}, {url: 'https://docs.example.org/new'});
  await new Promise((resolve) => setTimeout(resolve, 0));

  assert.equal(calls.tabMessages.at(-1).tabId, 51);
  assert.equal(calls.tabMessages.at(-1).message.blocked, true);
  assert.equal(calls.tabMessages.at(-1).message.hostname, 'docs.example.org');
});

test('reports an existing restricted page that cannot be covered', async () => {
  const {calls, sessionRules} = await loadWorker({
    openTabs: [{id: 31, url: 'https://example.org/already-open'}],
    missingReceiverTabIds: [31],
    scriptError: true,
  });
  calls.listeners.message({version: 1, revision: 8, rules: [{host: 'example.org'}]});
  await new Promise((resolve) => setTimeout(resolve, 0));

  assert.equal(calls.messages.at(-1).revision, 8);
  assert.match(calls.messages.at(-1).error, /already-open restricted site tab/);
  assert.equal(sessionRules()[0].condition.urlFilter, '||example.org^');
  assert.equal(calls.updates.length, 1);
});

test('reports DNR failures to the daemon', async () => {
  const {calls} = await loadWorker({
    updateError: true,
    initialRules: [{id: 10000, action: {type: 'redirect'}}],
  });
  calls.listeners.message({version: 1, revision: 4, rules: [{host: 'example.org'}]});
  await new Promise((resolve) => setTimeout(resolve, 0));

  assert.equal(calls.messages.at(-1).revision, 4);
  assert.match(calls.messages.at(-1).error, /test rule error/);
  assert.match(calls.messages.at(-1).error, /failed to clear stale rules/);
});

test('clears stale aw-limiter rules when a replacement is rejected', async () => {
  const {calls, sessionRules} = await loadWorker({
    rejectAddRules: true,
    initialRules: [
      {id: 42, action: {type: 'block'}},
      {id: 10000, action: {type: 'redirect'}},
    ],
  });
  calls.listeners.message({version: 1, revision: 5, rules: [{host: 'new.example.org'}]});
  await new Promise((resolve) => setTimeout(resolve, 0));

  assert.equal(calls.updates.length, 1);
  assert.deepEqual(JSON.parse(JSON.stringify(calls.updates[0].removeRuleIds)), [10000]);
  assert.deepEqual(JSON.parse(JSON.stringify(calls.updates[0].addRules)), []);
  assert.deepEqual(sessionRules(), [{id: 42, action: {type: 'block'}}]);
  assert.match(calls.messages.at(-1).error, /cleared stale rules/);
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
    [[10000], [10000, 12500]],
  );
  assert.deepEqual(JSON.parse(JSON.stringify(calls.updates[1].addRules)), []);
  assert.equal(calls.messages.at(-1).revision, 2);
});

test('rejects malformed rules and clears prior restrictions', async () => {
  const {calls, sessionRules} = await loadWorker({initialRules: [
    {id: 42, action: {type: 'block'}},
    {id: 10000, action: {type: 'redirect'}},
  ]});
  calls.listeners.message({version: 1, revision: 5, rules: [{host: 'not a hostname'}]});
  await new Promise((resolve) => setTimeout(resolve, 0));

  assert.equal(calls.updates.length, 1);
  assert.deepEqual(JSON.parse(JSON.stringify(calls.updates[0].removeRuleIds)), [10000]);
  assert.deepEqual(JSON.parse(JSON.stringify(calls.updates[0].addRules)), []);
  assert.deepEqual(sessionRules(), [{id: 42, action: {type: 'block'}}]);
  assert.equal(calls.messages.at(-1).revision, 5);
  assert.match(calls.messages.at(-1).error, /Invalid browser rules/);
});

test('disconnect clears only aw-limiter rules and schedules reconnect', async () => {
  const {calls} = await loadWorker({
    openTabs: [{id: 41, url: 'https://example.org/already-open'}],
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
  assert.equal(calls.tabMessages.at(-1).message.blocked, false);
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
