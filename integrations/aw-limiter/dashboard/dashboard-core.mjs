export function normalizePolicy(policy, profiles) {
  if (!policy || policy.version !== 1) {
    throw new Error('Unsupported or missing aw-limiter policy version.');
  }
  if (!Array.isArray(profiles)) throw new Error('Application profiles are unavailable.');

  const keys = new Map(profiles.map((profile) => [profile.key.toLowerCase(), profile.key]));
  const profilesByKey = new Map(profiles.map((profile) => [profile.key, profile]));
  const normalizeKeys = (values, field) => {
    if (!Array.isArray(values)) throw new Error(`${field} must be a list.`);
    const result = new Set();
    for (const value of values) {
      if (typeof value !== 'string' || !keys.has(value.trim().toLowerCase())) {
        throw new Error(`Unknown application in ${field}: ${String(value)}`);
      }
      const key = keys.get(value.trim().toLowerCase());
      if (!(profilesByKey.get(key)?.aliases?.length)) {
        throw new Error(`${key} has no detected application identifier.`);
      }
      result.add(key);
    }
    return [...result].sort();
  };

  const focusApps = normalizeKeys(policy.focus_apps ?? [], 'Focus selection');
  const limits = policy.daily_limits ?? {};
  if (!limits || typeof limits !== 'object' || Array.isArray(limits)) {
    throw new Error('Daily limits must be an object.');
  }
  const dailyLimits = {};
  for (const [app, seconds] of Object.entries(limits)) {
    if (typeof app !== 'string' || !keys.has(app.trim().toLowerCase())) {
      throw new Error(`Unknown application in daily limits: ${app}`);
    }
    if (!Number.isSafeInteger(seconds) || seconds <= 0) {
      throw new Error(`Daily limit for ${app} must be a positive number of seconds.`);
    }
    const key = keys.get(app.trim().toLowerCase());
    if (!(profilesByKey.get(key)?.aliases?.length)) {
      throw new Error(`${key} has no detected application identifier for a daily limit.`);
    }
    dailyLimits[key] = seconds;
  }
  const normalizeSites = (values, field) => {
    if (!Array.isArray(values)) throw new Error(`${field} must be a list.`);
    return [...new Set(values.map((value) => {
      if (typeof value !== 'string' || !value.trim() || /[\s/:?#@%]/u.test(value.trim())) throw new Error(`Invalid website domain in ${field}.`);
      let parsed;
      try { parsed = new URL(`https://${value.trim()}/`); } catch { throw new Error(`Invalid website domain in ${field}.`); }
      const hostname = parsed.hostname.toLowerCase().replace(/\.$/u, '');
      const dnsName = /^(?=.{1,253}$)[a-z0-9](?:[a-z0-9-]{0,61}[a-z0-9])?(?:\.[a-z0-9](?:[a-z0-9-]{0,61}[a-z0-9])?)*$/u.test(hostname);
      if (!hostname || !dnsName || parsed.port || parsed.pathname !== '/' || parsed.search || parsed.hash || parsed.username || parsed.password || /^\d+(?:\.\d+){3}$/u.test(hostname)) throw new Error(`Invalid website domain in ${field}.`);
      return hostname;
    }))].sort();
  };
  const focusSites = normalizeSites(policy.focus_sites ?? [], 'Focus websites');
  const rawSiteLimits = policy.daily_site_limits ?? {};
  if (!rawSiteLimits || typeof rawSiteLimits !== 'object' || Array.isArray(rawSiteLimits)) throw new Error('Daily website limits must be an object.');
  const dailySiteLimits = {};
  for (const [site, seconds] of Object.entries(rawSiteLimits)) {
    const [host] = normalizeSites([site], 'Daily website limits');
    if (!Number.isSafeInteger(seconds) || seconds <= 0) throw new Error(`Daily website limit for ${host} must be positive seconds.`);
    dailySiteLimits[host] = seconds;
  }
  if (new Set([...focusSites, ...Object.keys(dailySiteLimits)]).size > 128) {
    throw new Error('Configure at most 128 website rules.');
  }
  const activeApps = new Set([...focusApps, ...Object.keys(dailyLimits)]);
  const appProfiles = Object.fromEntries([...activeApps].sort().map((key) => {
    const profile = profilesByKey.get(key);
    if (!profile?.aliases?.length) {
      throw new Error(`${key} has no detected application identifier.`);
    }
    return [key, {
      name: profile.name || key,
      aliases: [...new Set(profile.aliases.filter((alias) => typeof alias === 'string' && alias.trim()))],
    }];
  }));
  const settings = policy.settings ?? {};
  const activitywatch = settings.activitywatch ?? {};
  const awUrl = typeof activitywatch.base_url === 'string'
    ? activitywatch.base_url.trim()
    : 'http://localhost:5600/';
  let parsedUrl;
  try {
    parsedUrl = new URL(awUrl);
  } catch {
    throw new Error('ActivityWatch URL must be a valid HTTP or HTTPS address.');
  }
  if (!['http:', 'https:'].includes(parsedUrl.protocol) || !parsedUrl.hostname) {
    throw new Error('ActivityWatch URL must be a valid HTTP or HTTPS address.');
  }
  if (parsedUrl.username || parsedUrl.password || /[?#]/u.test(awUrl)) {
    throw new Error('ActivityWatch URL must not include credentials, a query, or a fragment.');
  }
  if (parsedUrl.protocol === 'http:' && !isLoopbackHost(parsedUrl.hostname)) {
    throw new Error('ActivityWatch must use HTTPS unless the server is on localhost or a loopback address.');
  }
  const bucket = (value) => typeof value === 'string' && value.trim() ? value.trim() : 'auto';
  const enforcement = settings.enforcement ?? {};
  const strategy = enforcement.strategy ?? 'auto';
  if (!['auto', 'hide', 'minimize'].includes(strategy)) {
    throw new Error('Choose a supported restriction strategy.');
  }
  return {
    version: 1,
    focus_apps: focusApps,
    daily_limits: dailyLimits,
    focus_sites: focusSites,
    daily_site_limits: dailySiteLimits,
    app_profiles: appProfiles,
    settings: {
      activitywatch: {
        base_url: awUrl,
        window_bucket: bucket(activitywatch.window_bucket),
        afk_bucket: bucket(activitywatch.afk_bucket),
        api_key: typeof activitywatch.api_key === 'string' && activitywatch.api_key.trim()
          ? activitywatch.api_key.trim()
          : null,
      },
      enforcement: {
        strategy,
        restore_on_unblock: enforcement.restore_on_unblock !== false,
        restore_on_shutdown: enforcement.restore_on_shutdown !== false,
      },
    },
  };
}

function isLoopbackHost(hostname) {
  const host = hostname.toLowerCase().replace(/^\[|\]$/gu, '');
  if (host === 'localhost' || host === '::1') return true;
  const octets = host.split('.');
  return octets.length === 4
    && Number(octets[0]) === 127
    && octets.every((octet) => /^\d{1,3}$/u.test(octet) && Number(octet) <= 255);
}

export function minutesToSeconds(value) {
  if (value === '' || value === null || value === undefined) return null;
  const minutes = typeof value === 'number' ? value : Number(value);
  if (!Number.isSafeInteger(minutes) || minutes <= 0 || minutes > Math.floor(Number.MAX_SAFE_INTEGER / 60)) {
    throw new Error('Enter a positive whole number of minutes, or leave the field empty.');
  }
  return minutes * 60;
}

export function indexWebsiteUsage(sites) {
  const index = new Map();
  for (const {host, seconds} of sites) {
    if (!Number.isFinite(seconds)) continue;
    let suffix = host;
    while (suffix) {
      index.set(suffix, (index.get(suffix) ?? 0) + seconds);
      const dot = suffix.indexOf('.');
      if (dot === -1) break;
      suffix = suffix.slice(dot + 1);
    }
  }
  return index;
}

export function websiteHosts(sites, focusSites, dailyLimits, ...drafts) {
  return [...new Set([
    ...sites.map((site) => site.host),
    ...focusSites,
    ...Object.keys(dailyLimits),
    ...drafts.flatMap(draft => [...draft.keys()]),
  ])].sort();
}

export function applySiteEdits(policy, edits) {
  const focusSites = new Set(policy.focus_sites ?? []);
  const limits = new Map(Object.entries(policy.daily_site_limits ?? {}));
  for (const [host, edit] of edits) {
    if (edit.invalid) throw new Error(`Enter whole minutes for ${host}, or leave its daily limit empty.`);
    if (edit.focus === true) focusSites.add(host);
    if (edit.focus === false) focusSites.delete(host);
    if (edit.limitMinutes !== undefined) {
      const seconds = minutesToSeconds(edit.limitMinutes.trim());
      if (seconds === null) limits.delete(host);
      else limits.set(host, seconds);
    }
  }
  return {...policy, focus_sites: [...focusSites], daily_site_limits: Object.fromEntries(limits)};
}

export function websiteEnforcementLabel(status) {
  const bridge = status?.website_enforcement;
  if (!bridge?.connected) return 'Connect the Brave extension to block websites.';
  if (bridge.state === 'failed') return `Brave failed to apply website rules${bridge.error ? `: ${bridge.error}` : '.'}`;
  if (bridge.state !== 'applied') return 'Brave is applying website rules…';
  return '';
}

export function policyWriteAvailability(status, policyAvailable) {
  if (!status) return { available: false, reason: 'Daemon status is unavailable. Reload after the daemon reconnects before saving.' };
  if (!policyAvailable) return { available: false, reason: 'Settings are unavailable. Reload after the daemon reconnects before saving.' };
  return { available: true, reason: '' };
}

export function focusStartIssue(policy, status, {requireTargets = false} = {}) {
  if (!policy) return 'Distraction settings are unavailable.';
  const apps = Boolean(policy.focus_apps?.length);
  const sites = Boolean(policy.focus_sites?.length);
  if (requireTargets && !apps && !sites) return 'Select an app or website to restrict during Focus.';
  if (apps && (!status?.focus_enforcement_available || !policyMatchesStatus(policy, status))) {
    return 'Selected apps cannot be closed right now. Check Diagnostics in Settings.';
  }
  return sites ? websiteEnforcementLabel(status) : '';
}

export function applyAppEdits(policy, edits) {
  const focusApps = new Set(policy.focus_apps);
  const dailyLimits = { ...policy.daily_limits };
  for (const [key, edit] of edits) {
    if (edit.focus === true) focusApps.add(key);
    if (edit.focus === false) focusApps.delete(key);
    if (edit.limitMinutes !== undefined) {
      const minutes = String(edit.limitMinutes).trim();
      const seconds = minutes === '' ? null : minutesToSeconds(minutes);
      if (seconds === null) delete dailyLimits[key];
      else dailyLimits[key] = seconds;
    }
  }
  return { ...policy, focus_apps: [...focusApps], daily_limits: dailyLimits };
}

export function policyMatchesStatus(policy, status) {
  if (!policy || !status || !Array.isArray(status.focus_apps) || !Array.isArray(status.app_profiles)) return false;
  const expectedFocus = [...(policy.focus_apps ?? [])].sort();
  const actualFocus = [...status.focus_apps].sort();
  if (JSON.stringify(expectedFocus) !== JSON.stringify(actualFocus)) return false;
  if (!status.app_profiles.every((profile) =>
    (policy.daily_limits?.[profile.key] ?? null) === (profile.daily_limit_seconds ?? null))) return false;
  return [...new Set([...expectedFocus, ...Object.keys(policy.daily_limits ?? {})])]
    .every((key) => policy.app_profiles?.[key]?.aliases?.length);
}

export function policyFromStatus(status) {
  const focusApps = [...(status?.focus_apps ?? [])];
  const dailyLimits = Object.fromEntries((status?.app_profiles ?? [])
    .filter((profile) => Number.isSafeInteger(profile.daily_limit_seconds) && profile.daily_limit_seconds > 0)
    .map((profile) => [profile.key, profile.daily_limit_seconds]));
  const activeApps = new Set([...focusApps, ...Object.keys(dailyLimits)]);
  return {
    version: 1,
    focus_apps: focusApps,
    daily_limits: dailyLimits,
    focus_sites: [...(status?.focus_sites ?? [])],
    daily_site_limits: status?.daily_site_limits ?? {},
    app_profiles: Object.fromEntries((status?.app_profiles ?? [])
      .filter((profile) => activeApps.has(profile.key))
      .map((profile) => [profile.key, {
        name: profile.name || profile.key,
        aliases: [...(profile.aliases ?? [])],
      }])),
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
  };
}
