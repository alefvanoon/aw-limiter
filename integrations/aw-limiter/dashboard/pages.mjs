import { applyAppEdits, minutesToSeconds, normalizePolicy, policyMatchesStatus, usageForWebsiteHost, websiteHosts } from './dashboard-core.mjs';

const filters = ['All', 'Running', 'Selected', 'Restricted'];
const timerFields = [['focus', 'Focus'], ['short_break', 'Short break'], ['long_break', 'Long break']];

const icons = {
  search: '<circle cx="10.5" cy="10.5" r="6.5"/><path d="m16 16 4.5 4.5"/>',
  refresh: '<path d="M20 5v5h-5M4 19v-5h5"/><path d="M6.1 8a7 7 0 0 1 11.6-2l2.2 3M4.1 15l2.2 3A7 7 0 0 0 18 16"/>',
  chevron: '<path d="m9 6 6 6-6 6"/>',
};

function icon(name) {
  return `<svg width="18" height="18" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.7" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true">${icons[name]}</svg>`;
}

function message(element, value, error = false) {
  element.textContent = value;
  element.classList.toggle('pg-error', error);
}

function appInitials(name) {
  const words = name.trim().split(/[\s._-]+/u).filter(Boolean);
  return words.slice(0, 2).map((word) => Array.from(word)[0]).join('').toLocaleUpperCase();
}

function distractionMarkup() {
  return `<header class="pg-header"><div><h1>Distractions</h1>
    <p>Choose which apps to close during Focus.</p></div><span class="pg-selected-count" id="selection-total">0 selected</span></header>
    <div class="pg-bar">
      <label class="pg-search">${icon('search')}<input type="search" id="app-search" aria-label="Search apps" placeholder="Search apps" autocomplete="off"></label>
      <button id="refresh-apps" type="button" class="pg-quiet">${icon('refresh')} Refresh apps</button>
    </div>
    <div class="pg-filter-line">
      <div class="pg-filters" role="group" aria-label="Filter apps">
        ${filters.map((name) => `<button type="button" data-filter="${name.toLowerCase()}" aria-pressed="${name === 'All'}">${name}</button>`).join('')}
      </div>
      <button type="button" class="pg-primary" id="save-apps" disabled>Save changes</button>
    </div>
    <p id="app-message" class="pg-message" role="status"></p>
    <div class="pg-list" id="app-rows" aria-label="Applications"></div>
    <p class="pg-empty" id="apps-empty">Loading applications…</p>
    <section class="pg-card pg-sites"><header class="pg-header"><div><h2>Websites</h2><p>Choose sites to block during Focus or set a daily limit.</p></div></header>
      <form class="pg-site-add" id="site-add-form"><label class="pg-search"><input id="site-host" type="text" inputmode="url" autocomplete="url" placeholder="example.com" aria-label="Website domain"></label><button class="pg-quiet" type="submit">Add website</button></form>
      <p class="pg-message" id="site-source" role="status">Loading websites from ActivityWatch…</p>
      <div id="site-rows" class="pg-site-list"></div>
      <div class="pg-actions"><button class="pg-primary" id="save-sites" type="button" disabled>Save website rules</button><span class="pg-message" id="site-message" role="status"></span></div>
    </section>`;
}

function settingsMarkup() {
  return `<header class="pg-header"><div><h1>Settings</h1>
    <p>Manage your timer, ActivityWatch connection, and window behavior.</p></div></header>
    <form class="pg-card" id="timer-form">
      <h2>Pomodoro durations</h2><p>Choose your focus and break lengths.</p>
      <fieldset class="pg-fields" disabled><div class="pg-duration-grid">
        ${timerFields.map(([key, title]) => `<label class="pg-field">${title}<span class="pg-unit"><input name="${key}" type="number" min="1" max="180" required step="1" inputmode="numeric" aria-label="${title} duration in minutes"><span>min</span></span></label>`).join('')}
      </div><div class="pg-actions"><button class="pg-primary" type="submit" disabled>Save durations</button><span class="pg-message" role="status"></span></div></fieldset>
    </form>
    <form id="preferences-form">
    <fieldset class="pg-fields" disabled>
      <section class="pg-card"><h2>ActivityWatch</h2><p>Daily limits use active window time and exclude time spent away.</p>
        <div class="pg-field-grid">
          <label class="pg-field pg-wide">Server URL<input name="url" type="url" required autocomplete="url" placeholder="http://localhost:5600/"></label>
          <label class="pg-field">Window bucket<input name="windowBucket" placeholder="auto"></label>
          <label class="pg-field">AFK bucket<input name="afkBucket" placeholder="auto"></label>
          <label class="pg-field pg-wide">API key <input name="apiKey" type="password" aria-describedby="api-hint" autocomplete="new-password" placeholder="Optional"><small id="api-hint" class="pg-note"></small></label>
          <label class="pg-check pg-wide" id="clear-key-row" hidden><input name="clearKey" type="checkbox">Remove saved API key</label>
        </div>
      </section>
      <section class="pg-card"><h2>Window behavior</h2><p>These controls apply to daily limits and manual app restrictions.</p>
        <label class="pg-field pg-strategy">When an app is restricted<select name="strategy"><option value="auto">Automatic for this desktop</option><option value="hide">Hide windows</option><option value="minimize">Minimize windows</option></select></label>
        <label class="pg-check"><input name="unblock" type="checkbox">Restore windows when a restriction ends</label>
        <label class="pg-check"><input name="shutdown" type="checkbox">Restore windows when aw-limiter stops</label>
      </section>
      <div class="pg-actions"><button class="pg-primary" type="submit" disabled>Save preferences</button><span class="pg-message" role="status"></span></div>
    </fieldset></form>
    <details class="pg-card pg-diagnostics"><summary>Diagnostics ${icon('chevron')}</summary>
      <dl class="pg-diagnostic-list"></dl>
      <div class="pg-manual"><div><h3>Manual Focus</h3><p>Close selected apps independently of the timer.</p></div>
        <button class="pg-quiet" id="manual-focus" type="button" disabled>Turn on</button></div><p class="pg-message" id="manual-message" role="status"></p>
    </details>`;
}

export function createPages({ distractions, settings, api, refresh, navigate }) {
  distractions.classList.add('management-page');
  settings.classList.add('management-page');
  distractions.innerHTML = distractionMarkup();
  settings.innerHTML = settingsMarkup();
  const app = (selector) => distractions.querySelector(selector);
  const pref = (selector) => settings.querySelector(selector);
  const rows = new Map();
  const edits = new Map();
  const list = app('#app-rows');
  const search = app('#app-search');
  const saveApps = app('#save-apps');
  const appMessage = app('#app-message');
  const prefs = pref('#preferences-form');
  const fields = prefs.elements;
  const timerForm = pref('#timer-form');
  const timerInput = timerForm.elements;
  let filter = 'all';
  let status = null;
  let policy = null;
  let policyAvailable = false;
  let timer = null;
  let prefsDirty = false;
  let timerDirty = false;
  let applying = false;
  let configuring = false;
  let settingsSignature = '';
  let timerSignature = '';
  let catalogSignature = '';
  let websiteUsage = null;
  let websiteLoadedAt = 0;
  let websitePending = false;
  let siteSignature = '';
  const siteEdits = new Map();
  const siteRows = app('#site-rows');
  const siteMessage = app('#site-message');
  const saveSites = app('#save-sites');

  function renderSites() {
    if (!policy) { saveSites.disabled = true; return; }
    const hosts = websiteHosts(websiteUsage?.sites ?? [], policy.focus_sites ?? [], policy.daily_site_limits ?? {}, siteEdits);
    const signature = JSON.stringify([hosts, policy.focus_sites, policy.daily_site_limits, [...siteEdits], websiteUsage, applying, policyAvailable]);
    if (signature === siteSignature) {
      saveSites.disabled = !siteEdits.size || applying;
      return;
    }
    siteSignature = signature;
    const rows = hosts.map((host) => {
      const savedLimit = policy.daily_site_limits?.[host] ? String(policy.daily_site_limits[host] / 60) : '';
      const edit = siteEdits.get(host) ?? {};
      const selected = edit.focus ?? (policy.focus_sites ?? []).includes(host);
      const minutes = edit.limitMinutes ?? savedLimit;
      const used = usageForWebsiteHost(websiteUsage?.sites ?? [], host, Boolean(websiteUsage?.available));
      const row = document.createElement('div');
      row.className = 'pg-site-row';
      const label = document.createElement('label');
      label.className = 'pg-site-name';
      const toggle = document.createElement('input');
      toggle.type = 'checkbox'; toggle.checked = selected;
      toggle.disabled = applying;
      toggle.setAttribute('aria-label', `Block ${host} during Focus`);
      toggle.addEventListener('change', () => { siteEdits.set(host, { ...siteEdits.get(host), focus: toggle.checked }); renderSites(); });
      const name = document.createElement('span'); name.textContent = host;
      const usage = document.createElement('small'); usage.textContent = Number.isFinite(used) ? `${Math.floor(used / 60)} min today` : 'No ActivityWatch data';
      label.append(toggle, name, usage);
      const limit = document.createElement('label'); limit.className = 'pg-site-limit'; limit.textContent = 'Limit / day';
      const input = document.createElement('input'); input.type = 'number'; input.min = '1'; input.step = '1'; input.placeholder = 'Off'; input.value = minutes;
      input.disabled = applying;
      input.setAttribute('aria-label', `${host} daily limit in minutes`);
      input.addEventListener('input', () => { siteEdits.set(host, { ...siteEdits.get(host), limitMinutes: input.value }); saveSites.disabled = !siteEdits.size || !policyAvailable; });
      limit.append(input); row.append(label, limit); return row;
    });
    siteRows.replaceChildren(...rows);
    const bridge = websiteUsage?.extension_connected ? 'Brave extension connected' : 'Brave extension not connected';
    app('#site-source').textContent = websiteUsage?.available
      ? `${bridge} · ActivityWatch Brave foreground time, excluding AFK`
      : `${bridge} · ${websiteUsage?.error || 'Loading websites from ActivityWatch…'}`;
    saveSites.disabled = !siteEdits.size || applying || !policyAvailable;
  }

  async function loadWebsites() {
    if (websitePending || Date.now() - websiteLoadedAt < 60000) return;
    websitePending = true;
    try { websiteUsage = await api('/api/websites'); }
    catch (error) { websiteUsage = { error: error.message, sites: [] }; }
    websiteLoadedAt = Date.now(); websitePending = false; renderSites();
  }
  let rowId = 0;

  function keyHint() {
    const saved = Boolean(policy?.retain_api_key);
    pref('#clear-key-row').hidden = !saved;
    let hint = 'Optional for servers that require authentication.';
    if (fields.clearKey.checked) hint = 'The saved key will be removed.';
    else if (fields.apiKey.value.trim()) hint = 'This key will be saved for the entered server.';
    else if (saved && fields.url.value.trim() !== policy.settings.activitywatch.base_url) {
      hint = 'Changing the server URL clears the saved key. Enter a key for the new server if needed.';
    } else if (saved) hint = 'A key is saved. Leave this blank to keep it.';
    pref('#api-hint').textContent = hint;
  }

  function renderForms() {
    const signature = JSON.stringify([policy?.settings, policy?.retain_api_key]);
    if (policy && !prefsDirty && signature !== settingsSignature) {
      const normalized = normalizePolicy({ version: 1, settings: policy.settings }, []);
      const { activitywatch: aw, enforcement } = normalized.settings;
      fields.url.value = aw.base_url;
      fields.windowBucket.value = aw.window_bucket;
      fields.afkBucket.value = aw.afk_bucket;
      fields.apiKey.value = '';
      fields.clearKey.checked = false;
      fields.strategy.value = enforcement.strategy;
      fields.unblock.checked = enforcement.restore_on_unblock;
      fields.shutdown.checked = enforcement.restore_on_shutdown;
      settingsSignature = signature;
      keyHint();
    }
    const durations = JSON.stringify(timer?.durations);
    if (!timerDirty && timer?.durations && durations !== timerSignature) {
      for (const [name] of timerFields) timerInput[name].value = timer.durations[name];
      timerSignature = durations;
    }
    prefs.querySelector('fieldset').disabled = applying || !status || !policy || !policyAvailable;
    prefs.querySelector('button').disabled = !prefsDirty || !policyAvailable;
    timerForm.querySelector('fieldset').disabled = configuring || !timer?.durations;
    timerForm.querySelector('button').disabled = !timerDirty;
  }

  function renderDiagnostics() {
    const manual = Boolean(status?.manual_focus_enabled);
    const appsSelected = Boolean(policy?.focus_apps?.length);
    const sitesSelected = Boolean(policy?.focus_sites?.length);
    const appReady = !appsSelected || (status?.backend_healthy && status?.enforcement_available && policyMatchesStatus(policy, status));
    const siteReady = !sitesSelected || Boolean(websiteUsage?.extension_connected);
    const button = pref('#manual-focus');
    button.textContent = manual ? 'Turn off' : 'Turn on';
    button.disabled = applying || !status || (!manual && ((!appsSelected && !sitesSelected) || !appReady || !siteReady || edits.size > 0 || siteEdits.size > 0));
    const values = [
      ['Daemon', status?.daemon_running ? 'Connected' : 'Unavailable'],
      ['Desktop backend', status ? `${status.backend} · ${status.backend_healthy ? 'Healthy' : 'Unavailable'}` : 'Unavailable'],
      ['Window enforcement', status?.enforcement_available ? 'Available' : 'Unavailable'],
      ['Daily limits', !status ? 'Unavailable' : !status.budget_monitor_enabled ? 'No limits configured' : status.budget_monitor_healthy ? 'Monitoring' : 'Waiting for ActivityWatch'],
    ];
    if (status?.focus_error) values.push(['Focus error', status.focus_error]);
    const target = pref('.pg-diagnostic-list');
    target.replaceChildren(...values.flatMap(([label, value]) => {
      const term = document.createElement('dt');
      const detail = document.createElement('dd');
      term.textContent = label;
      detail.textContent = value;
      return [term, detail];
    }));
  }

  function makeRow(profile) {
    const node = document.createElement('article');
    const id = `app-details-${++rowId}`;
    node.className = 'pg-row';
    node.innerHTML = `<div class="pg-row-head">
      <button type="button" class="pg-app-summary" aria-expanded="false" aria-controls="${id}">
        <span class="pg-avatar" aria-hidden="true"><span></span></span><span class="pg-app-copy"><strong></strong><small></small></span>
        ${icon('chevron')}
      </button>
      <label class="pg-switch"><input type="checkbox" role="switch"><span aria-hidden="true"></span></label>
    </div>
    <div class="pg-detail" id="${id}" hidden>
      <label class="pg-field">Daily limit <span class="pg-unit"><input type="number" min="1" step="1" inputmode="numeric" placeholder="None"><span>min/day</span></span></label>
      <small class="pg-note">Leave empty for unlimited active time.</small>
      <dl><dt>App ID</dt><dd class="pg-app-key"></dd><dt>Matching identifiers</dt><dd class="pg-app-aliases"></dd><dt class="pg-shared">Shared identifiers excluded</dt><dd class="pg-shared pg-app-shared"></dd></dl>
    </div>`;
    const q = (selector) => node.querySelector(selector);
    const row = {node, summary: q('button'), title: q('strong'), sub: q('small'), detail: q('.pg-detail'),
      toggle: q('[role="switch"]'), limit: q('input[type="number"]'), avatar: q('.pg-avatar'), profile};
    const img = document.createElement('img');
    img.loading = 'lazy';
    img.alt = '';
    // Keep it renderable so the browser can start lazy loading. The initials
    // remain visible until a successful load adds the class below.
    img.addEventListener('load', () => { img.classList.add('is-loaded'); });
    img.addEventListener('error', () => { img.hidden = true; });
    img.src = `/api/icons/${encodeURIComponent(profile.key)}`;
    row.avatar.append(img);
    row.summary.addEventListener('click', () => {
      row.detail.hidden = !row.detail.hidden;
      row.summary.setAttribute('aria-expanded', String(!row.detail.hidden));
    });
    row.toggle.addEventListener('change', () => edit(profile.key, {focus: row.toggle.checked}));
    row.limit.addEventListener('input', () => edit(profile.key, {limitMinutes: row.limit.value, invalid: row.limit.validity.badInput}));
    return row;
  }

  function syncRows(profiles) {
    const known = new Set();
    profiles.forEach((profile, index) => {
      const key = profile.key;
      known.add(key);
      const row = rows.get(key) || makeRow(profile);
      rows.set(key, row);
      row.profile = profile;
      const name = profile.name || key;
      row.title.textContent = name;
      row.toggle.setAttribute('aria-label', `Close ${name} during Focus`);
      row.limit.setAttribute('aria-label', `Daily limit for ${name} in minutes`);
      row.avatar.firstElementChild.textContent = appInitials(name);
      row.node.querySelector('.pg-app-key').textContent = key;
      row.node.querySelector('.pg-app-aliases').textContent = profile.aliases?.join(', ') || 'No unique identifiers available';
      row.node.querySelector('.pg-app-shared').textContent = profile.ambiguous_aliases?.join(', ') || 'Multiple apps share this identity';
      for (const el of row.node.querySelectorAll('.pg-shared')) el.hidden = !profile.ambiguous;
      if (list.children[index] !== row.node) list.insertBefore(row.node, list.children[index] || null);
    });
    for (const [key, row] of rows) {
      if (!known.has(key)) {
        row.node.remove();
        rows.delete(key);
      }
    }
  }

  function renderApps() {
    const selected = new Set(policy?.focus_apps ?? []);
    for (const [key, edit] of edits) {
      if (edit.focus === true) selected.add(key);
      else if (edit.focus === false) selected.delete(key);
    }
    const restricted = new Set(status?.blocked_apps ?? []);
    const query = search.value.trim().toLocaleLowerCase();
    let visible = 0;
    for (const [key, row] of rows) {
      const { profile } = row;
      const seconds = policy?.daily_limits?.[key];
      const savedLimit = seconds ? String(seconds / 60) : '';
      const minutes = edits.get(key)?.limitMinutes ?? savedLimit;
      row.toggle.checked = selected.has(key);
      row.limit.disabled = row.toggle.disabled = applying || !status || !policy || !profile.aliases?.length;
      if (row.limit.value !== minutes && document.activeElement !== row.limit) row.limit.value = minutes;
      const subtitle = [
        restricted.has(key) ? 'Restricted now' : profile.running ? 'Running' : profile.installed ? 'Installed' : 'Saved app',
        minutes ? `${minutes} min/day` : '',
        !profile.aliases?.length ? 'No unique identifier' : '',
      ].filter(Boolean).join(' · ');
      if (row.sub.textContent !== subtitle) row.sub.textContent = subtitle;
      const matchesFilter = filter === 'all' || (filter === 'running' && profile.running) ||
        (filter === 'selected' && selected.has(key)) || (filter === 'restricted' && restricted.has(key));
      const matchesQuery = !query || [profile.name, key, ...(profile.aliases ?? []), ...(profile.ambiguous_aliases ?? [])]
        .join(' ').toLocaleLowerCase().includes(query);
      row.node.hidden = !(matchesFilter && matchesQuery);
      if (!row.node.hidden) visible += 1;
    }
    const empty = app('#apps-empty');
    empty.hidden = visible > 0;
    if (!visible) empty.textContent = !status ? 'App catalog unavailable.' : !rows.size ? 'Open an app, then refresh the catalog.' :
      query ? 'No apps match your search.' : filter === 'selected' ? 'No distractions selected. Choose apps from All.' :
      filter === 'restricted' ? 'No apps are currently restricted.' : 'No running apps found.';
    list.hidden = !visible;
    app('#selection-total').textContent = `${selected.size} selected`;
    app('#refresh-apps').disabled = applying || !status;
    saveApps.disabled = applying || !status || !policy || !policyAvailable || !edits.size;
    for (const button of distractions.querySelectorAll('[data-filter]')) button.setAttribute('aria-pressed', String(button.dataset.filter === filter));
  }

  function edit(key, change) {
    const draft = { ...edits.get(key), ...change };
    const seconds = policy?.daily_limits?.[key];
    if (draft.focus === (policy?.focus_apps ?? []).includes(key)) delete draft.focus;
    if (!draft.invalid && draft.limitMinutes === (seconds ? String(seconds / 60) : '')) delete draft.limitMinutes;
    if (!draft.invalid) delete draft.invalid;
    if (Object.keys(draft).length) edits.set(key, draft);
    else edits.delete(key);
    message(appMessage, edits.size ? 'Unsaved changes' : '');
    if (filter === 'selected' && change.focus === false) app('[data-filter="selected"]').focus();
    renderApps();
    renderDiagnostics();
  }

  function update(snapshot) {
    status = snapshot.status;
    timer = snapshot.timer;
    policyAvailable = Boolean(snapshot.policyAvailable && snapshot.policy);
    if (!applying && snapshot.policy) policy = snapshot.policy;
    const profiles = status?.app_profiles;
    const signature = JSON.stringify(profiles);
    if (profiles && signature !== catalogSignature) {
      syncRows(profiles);
      catalogSignature = signature;
    }
    renderApps();
    renderForms();
    renderDiagnostics();
    renderSites();
    void loadWebsites();
  }

  app('#site-add-form').addEventListener('submit', (event) => {
    event.preventDefault();
    const input = app('#site-host');
    try {
      const normalized = normalizePolicy({ version: 1, focus_sites: [input.value] }, status?.app_profiles ?? []).focus_sites[0];
      siteEdits.set(normalized, siteEdits.get(normalized) ?? { focus: false, limitMinutes: '' });
      input.value = ''; renderSites();
    } catch (error) { message(siteMessage, error.message, true); }
  });
  saveSites.addEventListener('click', () => policyAction(siteMessage, async () => {
    const focusSites = new Set(policy.focus_sites ?? []);
    const limits = { ...(policy.daily_site_limits ?? {}) };
    for (const [host, edit] of siteEdits) {
      if (edit.focus === true) focusSites.add(host);
      if (edit.focus === false) focusSites.delete(host);
      if (edit.limitMinutes !== undefined) {
        const seconds = minutesToSeconds(edit.limitMinutes.trim());
        if (seconds === null) delete limits[host]; else limits[host] = seconds;
      }
    }
    const next = normalizePolicy({ ...policy, focus_sites: [...focusSites], daily_site_limits: limits }, status?.app_profiles ?? []);
    policy = await api('/api/policy', { method: 'PUT', body: { ...next, retain_api_key: Boolean(policy.retain_api_key) } });
    siteEdits.clear(); message(siteMessage, 'Website rules saved.'); await refresh();
  }));

  async function policyAction(target, action) {
    if (applying || !status || !policyAvailable || !policy) {
      if (!policyAvailable) message(target, 'Settings are unavailable. Reload after the daemon reconnects before saving.', true);
      return;
    }
    applying = true;
    renderApps();
    renderForms();
    renderDiagnostics();
    renderSites();
    try {
      await action();
    } catch (error) {
      message(target, error.message, true);
    } finally {
      applying = false;
      renderApps();
      renderForms();
      renderDiagnostics();
      renderSites();
    }
  }

  saveApps.addEventListener('click', () => policyAction(appMessage, async () => {
    for (const [key, draft] of edits) {
      if (draft.invalid || (draft.limitMinutes && (!Number.isSafeInteger(Number(draft.limitMinutes)) || Number(draft.limitMinutes) <= 0))) {
        editLimit(key);
        throw new Error('Enter a positive whole number of minutes, or leave the limit empty.');
      }
    }
    const next = normalizePolicy(applyAppEdits(policy, edits), status.app_profiles);
    policy = await api('/api/policy', { method: 'PUT', body: { ...next, retain_api_key: Boolean(policy.retain_api_key) } });
    edits.clear();
    message(appMessage, 'Changes saved.');
    await refresh();
  }));

  app('#refresh-apps').addEventListener('click', () => policyAction(appMessage, async () => {
    message(appMessage, 'Refreshing apps…');
    status = await api('/api/apps/refresh', {method: 'POST'});
    await refresh();
    message(appMessage, edits.size ? 'App list refreshed. Unsaved changes.' : 'App list refreshed.');
  }));

  search.addEventListener('input', renderApps);
  for (const button of distractions.querySelectorAll('[data-filter]')) {
    button.addEventListener('click', () => { filter = button.dataset.filter; renderApps(); });
  }

  prefs.addEventListener('input', (event) => {
    prefsDirty = true;
    if (event.target === fields.apiKey && fields.apiKey.value.trim()) fields.clearKey.checked = false;
    if (event.target === fields.clearKey && fields.clearKey.checked) fields.apiKey.value = '';
    keyHint();
    message(prefs.querySelector('.pg-message'), 'Unsaved changes');
    renderForms();
  });
  prefs.addEventListener('submit', (event) => {
    event.preventDefault();
    const target = prefs.querySelector('.pg-message');
    policyAction(target, async () => {
      const next = normalizePolicy({ ...policy, settings: {
        activitywatch: { base_url: fields.url.value, window_bucket: fields.windowBucket.value,
          afk_bucket: fields.afkBucket.value, api_key: fields.clearKey.checked ? null : fields.apiKey.value },
        enforcement: { strategy: fields.strategy.value, restore_on_unblock: fields.unblock.checked,
          restore_on_shutdown: fields.shutdown.checked },
      } }, status.app_profiles);
      const retain = Boolean(policy.retain_api_key && !fields.clearKey.checked &&
        next.settings.activitywatch.base_url === policy.settings.activitywatch.base_url);
      policy = await api('/api/policy', {method: 'PUT', body: { ...next, retain_api_key: retain }});
      prefsDirty = false;
      settingsSignature = '';
      message(target, 'Preferences saved.');
      await refresh();
    });
  });
  timerForm.addEventListener('input', () => {
    timerDirty = true;
    message(timerForm.querySelector('.pg-message'), 'Unsaved changes');
    renderForms();
  });
  timerForm.addEventListener('submit', async (event) => {
    event.preventDefault();
    if (configuring) return;
    configuring = true;
    renderForms();
    const target = timerForm.querySelector('.pg-message');
    try {
      const durations = Object.fromEntries(timerFields.map(([key]) => [key, Number(timerInput[key].value)]));
      durations.focus_mode = timer?.durations.focus_mode ?? 60;
      timer = await api('/api/timer', {method: 'POST', body: {action: 'configure', ...durations}});
      timerDirty = false;
      timerSignature = '';
      message(target, 'Durations saved.');
      await refresh();
    } catch (error) {
      message(target, error.message, true);
    } finally {
      configuring = false;
      renderForms();
    }
  });
  pref('#manual-focus').addEventListener('click', () => {
    const target = pref('#manual-message');
    policyAction(target, async () => {
      const enabled = !status.manual_focus_enabled;
      status = await api('/api/focus', {method: 'POST', body: {version: 1, enabled}});
      message(target, enabled ? 'Manual Focus is on.' : 'Manual Focus is off.');
      await refresh();
    });
  });

  function editLimit(key) {
    navigate('distractions');
    filter = 'all';
    search.value = '';
    renderApps();
    const row = rows.get(key);
    if (!row) {
      search.focus();
      return;
    }
    row.detail.hidden = false;
    row.summary.setAttribute('aria-expanded', 'true');
    row.limit.focus();
    row.node.scrollIntoView({block: 'center'});
  }

  function showSelected() {
    navigate('distractions');
    filter = 'selected';
    search.value = '';
    renderApps();
    app('[data-filter="selected"]').focus();
  }

  return { update, editLimit, showSelected, websiteBridgeConnected: () => Boolean(websiteUsage?.extension_connected) };
}
