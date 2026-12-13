const HOST = 'org.aw_limiter';
const RULE_ID_START = 10000;
const RULE_ID_END = RULE_ID_START + 5000;
const TAB_RECONCILE_CONCURRENCY = 16;
const CLEANUP_ALARM = 'aw-limiter-cleanup';
let cleanupPending = false;
let port;
let updates = Promise.resolve();
let activeRules = [];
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
  if (!snapshot || snapshot.version !== 1 || !Array.isArray(snapshot.rules) || snapshot.rules.length > 2500) return [];
  return snapshot.rules.flatMap((rule, index) => {
    const host = typeof rule.host === 'string' ? rule.host.toLowerCase() : '';
    if (!/^(?=.{1,253}$)[a-z0-9](?:[a-z0-9-]{0,61}[a-z0-9])?(?:\.[a-z0-9](?:[a-z0-9-]{0,61}[a-z0-9])?)*$/.test(host)) return [];
    return [{
      host,
      dnrRule: {
        id: RULE_ID_START + index,
        priority: 1,
        action: { type: 'redirect', redirect: { extensionPath: '/blocked.html' } },
        condition: { urlFilter: `||${host}^`, resourceTypes: ['main_frame'] },
      },
    }];
  });
}

function matchesHost(hostname, host) {
  hostname = hostname.replace(/\.$/, '');
  return hostname === host || hostname.endsWith(`.${host}`);
}

async function applyToTab(tab, rules) {
  if (!Number.isInteger(tab?.id) || typeof tab.url !== 'string') return;

  let url;
  try {
    url = new URL(tab.url);
  } catch {
    return;
  }
  if (url.protocol !== 'http:' && url.protocol !== 'https:') return;

  const rule = rules.find((candidate) => matchesHost(url.hostname.toLowerCase(), candidate.host));
  const message = {
    type: 'aw-limiter:restriction',
    blocked: Boolean(rule),
    ...(rule ? {hostname: url.hostname} : {}),
  };

  try {
    await chrome.tabs.sendMessage(tab.id, message);
  } catch {
    if (!rule) return;

    try {
      await chrome.scripting.executeScript({
        target: {tabId: tab.id, frameIds: [0]},
        files: ['content-script.js'],
      });
      await chrome.tabs.sendMessage(tab.id, message);
    } catch {
      const currentTab = await chrome.tabs.get(tab.id).catch(() => null);
      if (!currentTab || currentTab.url !== tab.url) return;
      throw new Error('an already-open restricted site tab could not be covered');
    }
  }
}

async function reconcileOpenTabs(rules) {
  const tabs = await chrome.tabs.query({url: ['http://*/*', 'https://*/*']});
  let failures = 0;
  for (let offset = 0; offset < tabs.length; offset += TAB_RECONCILE_CONCURRENCY) {
    const batch = tabs.slice(offset, offset + TAB_RECONCILE_CONCURRENCY);
    const results = await Promise.allSettled(batch.map((tab) => applyToTab(tab, rules)));
    failures += results.filter((result) => result.status === 'rejected').length;
  }
  if (failures > 0) {
    throw new Error(`could not cover ${failures} already-open restricted site tab(s)`);
  }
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
    let rules;
    try {
      rules = rulesFor(snapshot);
      if (!Array.isArray(snapshot.rules) || rules.length !== snapshot.rules.length) {
        throw new Error('Invalid browser rules received from the daemon');
      }
      // DNR separator ^ excludes dots. Cover absolute DNS names explicitly.
      await replaceRules(rules.flatMap(({host, dnrRule}) => [
        dnrRule,
        {...dnrRule, id: dnrRule.id + 2500,
          condition: {...dnrRule.condition, urlFilter: `||${host}.^`}},
      ]));
      cleanupPending = false;
      chrome.alarms.clear(CLEANUP_ALARM);
    } catch (failure) {
      const applyError = errorText(failure);
      try {
        // updateSessionRules is atomic: a failed replacement leaves the old
        // aw-limiter rules active. Clear them so an unblock or changed policy
        // cannot leave stale restrictions in place indefinitely.
        await clearRestrictions();
        error = `Failed to apply website rules (${applyError}); cleared stale rules.`;
      } catch (cleanupFailure) {
        error = `Failed to apply website rules (${applyError}); failed to clear stale rules (${errorText(cleanupFailure)}).`;
      }
    }
    if (!error) {
      activeRules = rules;
      try {
        await reconcileOpenTabs(rules);
      } catch (failure) {
        error = `Website rules are active for new navigations, but ${errorText(failure)}. Close or refresh that tab and retry.`;
      }
    }
    if (connection === port) connection.postMessage({ version: 1, revision: snapshot.revision, error });
  });
}

async function clearRestrictions() {
  activeRules = [];
  const results = await Promise.allSettled([replaceRules([]), reconcileOpenTabs([])]);
  const failure = results.find(result => result.status === 'rejected');
  cleanupPending = Boolean(failure);
  if (failure) {
    chrome.alarms.create(CLEANUP_ALARM, {delayInMinutes: 0.5});
    throw failure.reason;
  }
  chrome.alarms.clear(CLEANUP_ALARM);
}

function onDisconnected(connection) {
  if (connection && connection !== port) return;
  if (connection === port) port = undefined;
  enqueue(clearRestrictions);
  const delay = reconnectDelayMinutes;
  reconnectDelayMinutes = Math.min(5, reconnectDelayMinutes * 2);
  chrome.alarms.create('aw-limiter-reconnect', { delayInMinutes: delay });
}

chrome.tabs.onUpdated.addListener((tabId, changeInfo, tab) => {
  if (changeInfo.status !== 'complete' && typeof changeInfo.url !== 'string') return;
  enqueue(() => applyToTab({...tab, id: tabId}, activeRules));
});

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
  if (alarm.name === CLEANUP_ALARM) enqueue(async () => {
    if (cleanupPending) await clearRestrictions();
  });
  if (alarm.name === 'aw-limiter-reconnect') connect();
});

chrome.runtime.onStartup.addListener(connect);
chrome.runtime.onInstalled.addListener(connect);
connect();
