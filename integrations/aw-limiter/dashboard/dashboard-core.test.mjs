import test from 'node:test';
import assert from 'node:assert/strict';
import {
  applyAppEdits,
  applySiteEdits,
  focusStartIssue,
  indexWebsiteUsage,
  minutesToSeconds,
  normalizePolicy,
  policyWriteAvailability,
  policyMatchesStatus,
  websiteHosts,
} from './dashboard-core.mjs';

const profiles = [
  { key: 'firefox', aliases: ['Firefox', 'org.mozilla.firefox'], daily_limit_seconds: 3600 },
  { key: 'editor', aliases: ['Code'], daily_limit_seconds: null },
];

test('policy edits require both a live daemon status and an available policy', () => {
  assert.deepEqual(policyWriteAvailability(null, true), {
    available: false,
    reason: 'Daemon status is unavailable. Reload after the daemon reconnects before saving.',
  });
  assert.equal(policyWriteAvailability({}, false).available, false);
  assert.deepEqual(policyWriteAvailability({}, true), {available: true, reason: ''});
});

test('website usage shown for a rule includes matching subdomains', () => {
  const index = indexWebsiteUsage([
    { host: 'example.com', seconds: 60 },
    { host: 'docs.example.com', seconds: 30 },
    { host: 'notexample.com', seconds: 120 },
    { host: 'uk.example.com', seconds: 15 },
  ]);
  assert.equal(index.get('example.com'), 105);
  assert.equal(index.get('docs.example.com'), 30);
  assert.equal(index.has('new.example.com'), false);
});

test('adding or editing a website preserves its other saved fields', () => {
  const policy = {focus_sites: ['example.com'], daily_site_limits: {'example.com': 300}};
  assert.deepEqual(applySiteEdits(policy, new Map([['example.com', {}]])), policy);
  assert.deepEqual(applySiteEdits(policy, new Map([['example.com', {focus: false}]])), {
    focus_sites: [], daily_site_limits: {'example.com': 300},
  });
});

test('invalid input cannot clear a saved website limit', () => {
  const policy = {focus_sites: [], daily_site_limits: {'example.com': 300}};
  assert.throws(() => applySiteEdits(policy, new Map([['example.com', {limitMinutes: '', invalid: true}]])), /example\.com/);
  assert.deepEqual(applySiteEdits(policy, new Map([['example.com', {limitMinutes: ''}]])), {
    focus_sites: [], daily_site_limits: {},
  });
});

test('Focus actions distinguish applied website rules from a connected bridge', () => {
  const policy = {focus_apps: [], focus_sites: ['example.com']};
  assert.match(focusStartIssue(policy, {website_enforcement: {connected: true, state: 'pending'}}), /applying/i);
  assert.match(focusStartIssue(policy, {website_enforcement: {connected: true, state: 'failed'}}), /failed/i);
  assert.match(focusStartIssue(policy, {website_enforcement: {connected: false, state: 'disconnected'}}), /connect/i);
  assert.equal(focusStartIssue(policy, {website_enforcement: {connected: true, state: 'applied'}}), '');
  assert.match(focusStartIssue({}, {}, {requireTargets: true}), /select/i);
  assert.equal(focusStartIssue({}, {}), '');
});

test('manually added websites render without ActivityWatch history', () => {
  assert.deepEqual(websiteHosts([], [], {}, new Map([['example.com', {focus: false}]])), ['example.com']);
});

test('website domains match the daemon DNS hostname validation', () => {
  assert.throws(() => normalizePolicy({version: 1, focus_sites: ['bad_name.example']}, profiles));
  assert.throws(() => normalizePolicy({version: 1, focus_sites: [`${'a'.repeat(64)}.example`]}, profiles));
  assert.deepEqual(normalizePolicy({version: 1, focus_sites: ['Example.COM.']}, profiles).focus_sites, ['example.com']);
});

test('saving edits to one app preserves rules for apps hidden by search', () => {
  const saved = normalizePolicy({
    version: 1,
    focus_apps: ['firefox'],
    daily_limits: { firefox: 3630, editor: 1800 },
  }, profiles);
  const edits = new Map([['editor', { focus: true, limitMinutes: '' }]]);
  const savedWithEdits = normalizePolicy(applyAppEdits(saved, edits), profiles);

  assert.deepEqual(savedWithEdits.focus_apps, ['editor', 'firefox']);
  assert.deepEqual(savedWithEdits.daily_limits, { firefox: 3630 });
});

test('invalid app limit input cannot silently remove a saved limit', () => {
  const policy = {focus_apps: [], daily_limits: {firefox: 3600}};
  assert.throws(
    () => applyAppEdits(policy, new Map([['firefox', {limitMinutes: '1.5'}]])),
    /positive whole number/,
  );
  assert.deepEqual(policy.daily_limits, {firefox: 3600});
  assert.deepEqual(applyAppEdits(policy, new Map([['firefox', {limitMinutes: ''}]])), {
    focus_apps: [], daily_limits: {},
  });
});

test('policy normalization retains configured profile keys and applies defaults', () => {
  assert.deepEqual(normalizePolicy({
    version: 1,
    focus_apps: ['firefox'],
    daily_limits: { editor: 7200 },
  }, profiles), {
    version: 1,
    focus_apps: ['firefox'],
    daily_limits: { editor: 7200 },
    focus_sites: [],
    daily_site_limits: {},
    app_profiles: {
      editor: { name: 'editor', aliases: ['Code'] },
      firefox: { name: 'firefox', aliases: ['Firefox', 'org.mozilla.firefox'] },
    },
    settings: {
      activitywatch: {
        base_url: 'http://localhost:5600/',
        window_bucket: 'auto',
        afk_bucket: 'auto',
        api_key: null,
      },
      enforcement: {
        strategy: 'auto',
        restore_on_unblock: true,
        restore_on_shutdown: true,
      },
    },
  });
});

test('policy stores discovered app identity without a manual profile', () => {
  assert.deepEqual(normalizePolicy({
    version: 1,
    focus_apps: ['org.mozilla.firefox'],
    daily_limits: { 'org.mozilla.firefox': 7200 },
  }, [{
    key: 'org.mozilla.firefox',
    name: 'Firefox',
    aliases: ['org.mozilla.firefox', 'firefox'],
    installed: true,
    running: true,
    ambiguous: false,
  }]), {
    version: 1,
    focus_apps: ['org.mozilla.firefox'],
    daily_limits: { 'org.mozilla.firefox': 7200 },
    focus_sites: [],
    daily_site_limits: {},
    app_profiles: {
      'org.mozilla.firefox': {
        name: 'Firefox',
        aliases: ['org.mozilla.firefox', 'firefox'],
      },
    },
    settings: {
      activitywatch: {
        base_url: 'http://localhost:5600/',
        window_bucket: 'auto',
        afk_bucket: 'auto',
        api_key: null,
      },
      enforcement: {
        strategy: 'auto',
        restore_on_unblock: true,
        restore_on_shutdown: true,
      },
    },
  });
});

test('policy keeps web-managed ActivityWatch and enforcement settings', () => {
  const normalized = normalizePolicy({
    version: 1,
    focus_apps: [],
    daily_limits: {},
    settings: {
      activitywatch: {
        base_url: 'http://localhost:5601',
        window_bucket: 'aw-watcher-window-test',
        afk_bucket: 'auto',
        api_key: 'secret',
      },
      enforcement: {
        strategy: 'minimize',
        restore_on_unblock: false,
        restore_on_shutdown: true,
      },
    },
  }, profiles);
  assert.equal(normalized.settings.activitywatch.base_url, 'http://localhost:5601');
  assert.equal(normalized.settings.activitywatch.window_bucket, 'aw-watcher-window-test');
  assert.equal(normalized.settings.activitywatch.api_key, 'secret');
  assert.deepEqual(normalized.settings.enforcement, {
    strategy: 'minimize',
    restore_on_unblock: false,
    restore_on_shutdown: true,
  });
});

test('policy rejects invalid ActivityWatch URLs', () => {
  assert.throws(() => normalizePolicy({
    version: 1,
    focus_apps: [],
    daily_limits: {},
    settings: { activitywatch: { base_url: 'file:///tmp/aw' } },
  }, profiles));
});

test('policy rejects ActivityWatch URLs with credentials, queries, or fragments', () => {
  for (const base_url of [
    'https://user:secret@activitywatch.example/',
    'https://activitywatch.example/?token=secret',
    'https://activitywatch.example/#secret',
    'https://activitywatch.example/?',
    'https://activitywatch.example/#',
  ]) {
    assert.throws(() => normalizePolicy({
      version: 1,
      focus_apps: [],
      daily_limits: {},
      settings: { activitywatch: { base_url } },
    }, profiles), /credentials, a query, or a fragment/u, base_url);
  }
});

test('policy accepts cleartext ActivityWatch only on loopback, matching daemon validation', () => {
  const normalizeAwUrl = (base_url) => normalizePolicy({
    version: 1,
    focus_apps: [],
    daily_limits: {},
    settings: { activitywatch: { base_url } },
  }, profiles);

  for (const url of [
    'http://localhost:5600/',
    'http://127.0.0.2:5600/',
    'http://[::1]:5600/',
    'https://activitywatch.example/',
  ]) {
    assert.doesNotThrow(() => normalizeAwUrl(url), url);
  }
  for (const url of ['http://192.0.2.1:5600/', 'http://activitywatch.example/']) {
    assert.throws(() => normalizeAwUrl(url), /HTTPS/u, url);
  }
});

test('policy normalization rejects unknown apps, invalid versions, and zero limits', () => {
  assert.throws(() => normalizePolicy({ version: 1, focus_apps: ['other'], daily_limits: {} }, profiles));
  assert.throws(() => normalizePolicy({ version: 3, focus_apps: [], daily_limits: {} }, profiles));
  assert.throws(() => normalizePolicy({ version: 1, focus_apps: [], daily_limits: { editor: 0 } }, profiles));
});

test('policy normalization rejects profiles without match aliases', () => {
  const profileWithoutAliases = [{ key: 'unmatched', aliases: [], daily_limit_seconds: null }];
  assert.throws(() => normalizePolicy({ version: 1, focus_apps: ['unmatched'], daily_limits: {} }, profileWithoutAliases));
  assert.throws(() => normalizePolicy({ version: 1, focus_apps: [], daily_limits: { unmatched: 120 } }, profileWithoutAliases));
});

test('minute conversion accepts unlimited fields and positive whole minutes', () => {
  assert.equal(minutesToSeconds(''), null);
  assert.equal(minutesToSeconds('90'), 5400);
  assert.throws(() => minutesToSeconds('0'));
  assert.throws(() => minutesToSeconds('1.5'));
});

test('saved policy matches only when daemon status reflects it', () => {
  assert.equal(policyMatchesStatus(
    {
      focus_apps: ['firefox'],
      daily_limits: { firefox: 3600, editor: 7200 },
      app_profiles: {
        firefox: { name: 'Firefox', aliases: ['Firefox'] },
        editor: { name: 'Editor', aliases: ['Code'] },
      },
    },
    { focus_apps: ['firefox'], app_profiles: profiles.map((profile) => ({
      ...profile,
      daily_limit_seconds: profile.key === 'editor' ? 7200 : 3600,
    })) },
  ), true);
});


test('website policy canonicalizes domains and preserves independent focus and daily rules', () => {
  const normalized = normalizePolicy({
    version: 1,
    focus_apps: [],
    daily_limits: {},
    focus_sites: ['WWW.YouTube.com'],
    daily_site_limits: { 'news.ycombinator.com': 3600 },
  }, profiles);
  assert.deepEqual(normalized.focus_sites, ['www.youtube.com']);
  assert.deepEqual(normalized.daily_site_limits, { 'news.ycombinator.com': 3600 });
});

test('website policy rejects URLs and zero daily site limits', () => {
  assert.throws(() => normalizePolicy({ version: 1, focus_sites: ['https://youtube.com/path'] }, profiles));
  assert.throws(() => normalizePolicy({ version: 1, daily_site_limits: { 'youtube.com': 0 } }, profiles));
});
