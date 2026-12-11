const HOST = 'org.aw_limiter';
const RULE_ID_START = 10000;
const RULE_ID_END = RULE_ID_START + 5000;
let port;
let updates = Promise.resolve();
let reconnectDelayMinutes = 0.5;

async function replaceRules(addRules) {
  const existing = await chrome.declarativeNetRequest.getSessionRules();
  const ownedRuleIds = existing
    .map((rule) => rule.id)
    .filter((id) => Number.isInteger(id) && id >= RULE_ID_START && id < RULE_ID_END);
  await chrome.declarativeNetRequest.updateSessionRules({
    removeRuleIds: ownedRuleIds,
    addRules,
  });
}

function errorText(error) {
  return String(error?.message ?? error).slice(0, 100);
}

function rulesFor(snapshot) {
  if (!snapshot || snapshot.version !== 1 || !Array.isArray(snapshot.rules) || snapshot.rules.length > 5000) return [];
  return snapshot.rules.flatMap((rule, index) => {
    const host = typeof rule.host === 'string' ? rule.host.toLowerCase() : '';
    if (!/^(?=.{1,253}$)[a-z0-9](?:[a-z0-9-]{0,61}[a-z0-9])?(?:\.[a-z0-9](?:[a-z0-9-]{0,61}[a-z0-9])?)*$/.test(host)) return [];
    return [{
      id: RULE_ID_START + index,
      priority: 1,
      action: { type: 'redirect', redirect: { extensionPath: '/blocked.html' } },
      condition: { urlFilter: `||${host}^`, resourceTypes: ['main_frame'] },
    }];
  });
}

function enqueue(action) {
  updates = updates.then(action).catch((error) => console.error('aw-limiter:', error));
}

function applyRules(connection, snapshot) {
  if (snapshot?.version !== 1 || !Number.isSafeInteger(snapshot.revision) || snapshot.revision < 0) {
    connection.disconnect();
    onDisconnected(connection);
    return;
  }
  enqueue(async () => {
    if (connection !== port) return;
    let error = null;
    try {
      const rules = rulesFor(snapshot);
      if (!Array.isArray(snapshot.rules) || rules.length !== snapshot.rules.length) {
        throw new Error('Invalid browser rules received from the daemon');
      }
      await replaceRules(rules);
    } catch (failure) {
      const applyError = errorText(failure);
      try {
        // updateSessionRules is atomic: a failed replacement leaves the old
        // aw-limiter rules active. Clear them so an unblock or changed policy
        // cannot leave stale restrictions in place indefinitely.
        await replaceRules([]);
        error = `Failed to apply website rules (${applyError}); cleared stale rules.`;
      } catch (cleanupFailure) {
        error = `Failed to apply website rules (${applyError}); failed to clear stale rules (${errorText(cleanupFailure)}).`;
      }
    }
    if (connection === port) connection.postMessage({ version: 1, revision: snapshot.revision, error });
  });
}

function onDisconnected(connection) {
  if (connection && connection !== port) return;
  if (connection === port) port = undefined;
  enqueue(() => replaceRules([]));
  const delay = reconnectDelayMinutes;
  reconnectDelayMinutes = Math.min(5, reconnectDelayMinutes * 2);
  chrome.alarms.create('aw-limiter-reconnect', { delayInMinutes: delay });
}

function connect() {
  if (port) return;
  try {
    chrome.alarms.clear('aw-limiter-reconnect');
    const connection = chrome.runtime.connectNative(HOST);
    port = connection;
    connection.onMessage.addListener((snapshot) => {
      reconnectDelayMinutes = 0.5;
      applyRules(connection, snapshot);
    });
    connection.onDisconnect.addListener(() => {
      if (chrome.runtime.lastError) console.warn('aw-limiter:', chrome.runtime.lastError.message);
      onDisconnected(connection);
    });
    connection.postMessage({ version: 1 });
  } catch {
    const failed = port;
    onDisconnected(failed);
    failed?.disconnect();
  }
}

chrome.alarms.onAlarm.addListener((alarm) => {
  if (alarm.name === 'aw-limiter-reconnect') connect();
});

chrome.runtime.onStartup.addListener(connect);
chrome.runtime.onInstalled.addListener(connect);
connect();
