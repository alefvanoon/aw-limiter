const HOST = 'org.aw_limiter';
let port;
let updates = Promise.resolve();
let reconnectDelayMinutes = 0.5;

function clearRules() {
  updates = updates.then(async () => {
    const rules = await chrome.declarativeNetRequest.getSessionRules();
    const ids = rules.map((rule) => rule.id);
    if (ids.length) await chrome.declarativeNetRequest.updateSessionRules({ removeRuleIds: ids });
  }).catch(() => {});
}

function rulesFor(snapshot) {
  if (!snapshot || snapshot.version !== 1 || !Array.isArray(snapshot.rules) || snapshot.rules.length > 5000) return [];
  return snapshot.rules.flatMap((rule, index) => {
    const host = typeof rule.host === 'string' ? rule.host.toLowerCase() : '';
    if (!/^(?=.{1,253}$)[a-z0-9](?:[a-z0-9-]{0,61}[a-z0-9])?(?:\.[a-z0-9](?:[a-z0-9-]{0,61}[a-z0-9])?)*$/.test(host)) return [];
    return [{
      id: 10000 + index,
      priority: 1,
      action: { type: 'redirect', redirect: { extensionPath: '/blocked.html' } },
      condition: { urlFilter: `||${host}^`, resourceTypes: ['main_frame'] },
    }];
  });
}

function applyRules(snapshot) {
  const addRules = rulesFor(snapshot);
  updates = updates.then(async () => {
    const existing = await chrome.declarativeNetRequest.getSessionRules();
    await chrome.declarativeNetRequest.updateSessionRules({
      removeRuleIds: existing.map((rule) => rule.id),
      addRules,
    });
  }).catch(() => {});
}

function connect() {
  if (port) return;
  try {
    chrome.alarms.clear('aw-limiter-reconnect');
    port = chrome.runtime.connectNative(HOST);
    port.onMessage.addListener((snapshot) => {
      reconnectDelayMinutes = 0.5;
      applyRules(snapshot);
    });
    port.onDisconnect.addListener(() => {
      port = undefined;
      clearRules();
      const delay = reconnectDelayMinutes;
      reconnectDelayMinutes = Math.min(5, reconnectDelayMinutes * 2);
      chrome.alarms.create('aw-limiter-reconnect', { delayInMinutes: delay });
    });
    port.postMessage({ version: 1 });
  } catch {
    clearRules();
  }
}

chrome.alarms.onAlarm.addListener((alarm) => {
  if (alarm.name === 'aw-limiter-reconnect') connect();
});

chrome.runtime.onStartup.addListener(connect);
chrome.runtime.onInstalled.addListener(connect);
connect();
