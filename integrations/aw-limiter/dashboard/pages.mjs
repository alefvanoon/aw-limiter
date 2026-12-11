import { applyAppEdits, applySiteEdits, focusStartIssue, indexWebsiteUsage, normalizePolicy, policyWriteAvailability, websiteEnforcementLabel, websiteHosts } from './dashboard-core.mjs';

const filters = ['All', 'Running', 'Selected', 'Restricted'];
const timerFields = [['focus', 'Focus'], ['short_break', 'Short break'], ['long_break', 'Long break'], ['focus_mode', 'Focus countdown']];

const icons = {
  search: '<circle cx="10.5" cy="10.5" r="6.5"/><path d="m16 16 4.5 4.5"/>',
  refresh: '<path d="M20 5v5h-5M4 19v-5h5"/><path d="M6.1 8a7 7 0 0 1 11.6-2l2.2 3M4.1 15l2.2 3A7 7 0 0 0 18 16"/>',
  chevron: '<path d="m9 6 6 6-6 6"/>',
};

function icon(name) {
  return `<svg width="18" height="18" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.7" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true">${icons[name]}</svg>`;
}

function message(element, value, error = false) {
  if (element.textContent !== value) element.textContent = value;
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
      <p class="pg-message" id="site-bridge" role="status"></p>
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
        ${timerFields.map(([key, title]) => `<label class="pg-field">${title}<span class="pg-unit"><input name="${key}" type="number" min="1" max="${key === 'focus_mode' ? 720 : 180}" required step="1" inputmode="numeric" aria-label="${title} duration in minutes"><span>min</span></span></label>`).join('')}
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
        <p id="strategy-warning" class="pg-message pg-error" role="status" hidden></p>
        <label class="pg-check"><input name="unblock" type="checkbox">Restore windows when a restriction ends</label>
        <label class="pg-check"><input name="shutdown" type="checkbox">Restore windows when aw-limiter stops</label>
      </section>
      <div class="pg-actions"><button class="pg-primary" type="submit" disabled>Save preferences</button><span class="pg-message" role="status"></span></div>
      <p class="pg-message" id="prefs-conflict" role="status" hidden></p>
    </fieldset></form>
    <details class="pg-card pg-diagnostics"><summary>Diagnostics ${icon('chevron')}</summary>
      <dl class="pg-diagnostic-list"></dl>
      <div class="pg-manual"><div><h3>Manual Focus</h3><p id="manual-hint">Restrict selected apps and websites independently of the timer.</p></div>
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
  const prefsEdits = new Set();
  const draftRevisions = new Map();
  const reviewRequired = new Map();
  let timerDirty = false;
  let applying = false;
  let configuring = false;
  let settingsSignature = '';
  let timerSignature = '';
  let catalogSignature = '';
  let websiteUsage = null;
  let websitesVisible = false;
  let websiteLoadedAt = 0;
  let websitePending = false;
  let websiteUsageIndex = new Map();
  const addedSites = new Set();
  const siteEdits = new Map();
  const siteRows = new Map();
  const siteAddForm = app('#site-add-form');
  const siteList = app('#site-rows');
  const siteMessage = app('#site-message');
  const saveSites = app('#save-sites');

  function makeSiteRow(host) {
    const node = document.createElement('div');
    node.className = 'pg-site-row';
    node.innerHTML = `<label class="pg-site-name"><input type="checkbox"><span></span><small></small></label>
      <label class="pg-site-limit">Limit / day <input type="number" min="1" step="1" placeholder="Off"></label>`;
    const toggle = node.querySelector('[type="checkbox"]');
    const input = node.querySelector('[type="number"]');
    const usage = node.querySelector('small');
    node.querySelector('span').textContent = host;
    toggle.setAttribute('aria-label', `Block ${host} during Focus`);
    input.setAttribute('aria-label', `${host} daily limit in minutes`);
    toggle.addEventListener('change', () => editSite(host, {focus: toggle.checked}));
    input.addEventListener('input', () => editSite(host, {limitMinutes: input.value, invalid: !input.validity.valid}));
    return {node, toggle, input, usage};
  }

  function editSite(host, change) {
    if (!policy) return;
    const draft = {...siteEdits.get(host), ...change};
    const touched = [];
    if (change.focus !== undefined) touched.push(`${host}:focus`);
    if (change.limitMinutes !== undefined) touched.push(`${host}:limit`);
    captureDraft('sites', touched);
    if (draft.focus === (policy.focus_sites ?? []).includes(host)) delete draft.focus;
    if (!draft.invalid && draft.limitMinutes === String((policy.daily_site_limits?.[host] ?? 0) / 60 || '')) delete draft.limitMinutes;
    if (!draft.invalid) delete draft.invalid;
    if (Object.keys(draft).length) {
      siteEdits.set(host, draft);
    } else siteEdits.delete(host);
    if (!siteEdits.size) draftRevisions.delete('sites');
    const siteReview = reviewRequired.get('sites');
    message(siteMessage, draft.invalid ? 'Enter a positive whole number of minutes, or leave the limit empty.' : siteReview?.size ? `Review the latest saved values shown on the rows and edit each affected field (${siteReview.size} left).` : siteEdits.size ? 'Unsaved changes' : '', Boolean(draft.invalid));
    renderSites();
    renderDiagnostics();
  }

  function renderSites() {
    const writeAvailability = policyWriteAvailability(status, policyAvailable);
    for (const control of siteAddForm.querySelectorAll('input, button')) {
      control.disabled = applying || !writeAvailability.available;
    }
    if (!policy) { saveSites.disabled = true; return; }
    const selected = new Set(policy.focus_sites ?? []);
    const blocked = new Set(status?.website_budget_blocked ?? []);
    const hosts = websiteHosts(websiteUsage?.sites ?? [], selected, policy.daily_site_limits ?? {}, addedSites, siteEdits);
    const bridgeIssue = websiteEnforcementLabel(status);
    const known = new Set(hosts);
    for (const [host, row] of siteRows) {
      if (!known.has(host)) { row.node.remove(); siteRows.delete(host); }
    }
    for (const [index, host] of hosts.entries()) {
      const row = siteRows.get(host) ?? makeSiteRow(host);
      siteRows.set(host, row);
      const draft = siteEdits.get(host);
      const limit = policy.daily_site_limits?.[host];
      const minutes = draft?.limitMinutes ?? (limit ? String(limit / 60) : '');
      const used = websiteUsageIndex.get(host) ?? 0;
      row.toggle.checked = draft?.focus ?? selected.has(host);
      row.toggle.disabled = row.input.disabled = applying || !writeAvailability.available;
      row.input.setAttribute('aria-invalid', String(Boolean(draft?.invalid)));
      if (row.input.value !== minutes && document.activeElement !== row.input) row.input.value = minutes;
      const detail = [websiteUsage?.available ? `${Math.floor(used / 60)} min today` : 'No ActivityWatch data'];
      if (blocked.has(host)) detail.push(bridgeIssue ? 'Daily limit reached' : 'Daily limit reached · blocked');
      const review = reviewRequired.get('sites');
      if (review?.has(`${host}:focus`)) detail.push(`Latest saved Focus: ${(policy.focus_sites ?? []).includes(host) ? 'selected' : 'off'}`);
      if (review?.has(`${host}:limit`)) detail.push(`Latest saved limit: ${limit ? `${limit / 60} min/day` : 'off'}`);
      const label = detail.join(' · ');
      if (row.usage.textContent !== label) row.usage.textContent = label;
      if (siteList.children[index] !== row.node) siteList.insertBefore(row.node, siteList.children[index] ?? null);
    }
    message(app('#site-bridge'), writeAvailability.reason || bridgeIssue || 'Brave website rules are up to date.', !writeAvailability.available || status?.website_enforcement?.state === 'failed');
    message(app('#site-source'), websiteUsage?.available ? 'ActivityWatch Brave foreground time, excluding time away.' : websiteUsage?.error || 'Loading websites from ActivityWatch…');
    saveSites.disabled = !siteEdits.size || applying || !writeAvailability.available || [...siteEdits.values()].some(draft => draft.invalid) || Boolean(reviewRequired.get('sites')?.size);
  }

  async function loadWebsites() {
    if (!websitesVisible || websitePending || Date.now() - websiteLoadedAt < 60000) return;
    websitePending = true;
    try { websiteUsage = await api('/api/websites'); }
    catch (error) { websiteUsage = { error: error.message, sites: [] }; }
    websiteUsageIndex = indexWebsiteUsage(websiteUsage?.sites ?? []);
    websiteLoadedAt = Date.now(); websitePending = false;
    if (websitesVisible) renderSites();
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
    if (policy && signature !== settingsSignature) {
      const normalized = normalizePolicy({ version: 1, settings: policy.settings }, []);
      const { activitywatch: aw, enforcement } = normalized.settings;
      const values = {url: aw.base_url, windowBucket: aw.window_bucket, afkBucket: aw.afk_bucket, apiKey: '',
        clearKey: false, strategy: enforcement.strategy, unblock: enforcement.restore_on_unblock, shutdown: enforcement.restore_on_shutdown};
      for (const [name, value] of Object.entries(values)) {
        const field = fields[name];
        if (!prefsEdits.has(name)) field[field.type === 'checkbox' ? 'checked' : 'value'] = value;
      }
      settingsSignature = signature;
      keyHint();
    }
    const durations = JSON.stringify(timer?.durations);
    if (!timerDirty && timer?.durations && durations !== timerSignature) {
      for (const [name] of timerFields) timerInput[name].value = timer.durations[name];
      timerSignature = durations;
    }
    for (const option of fields.strategy.options) {
      option.disabled = option.value !== 'auto' && !status?.capabilities?.[option.value];
    }
    const strategyUnsupported = Boolean(fields.strategy.selectedOptions[0]?.disabled);
    const warning = pref('#strategy-warning');
    warning.hidden = !strategyUnsupported;
    message(warning, strategyUnsupported ? 'The saved window action is unavailable on this desktop. Choose a supported action.' : '', strategyUnsupported);
    prefs.querySelector('fieldset').disabled = applying || !status || !policy || !policyAvailable;
    prefs.querySelector('button').disabled = !prefsEdits.size || !policyAvailable || strategyUnsupported || Boolean(reviewRequired.get('preferences')?.size);
    timerForm.querySelector('fieldset').disabled = configuring || !timer?.durations;
    timerForm.querySelector('button').disabled = !timerDirty;
    const preferenceReview = reviewRequired.get('preferences');
    const settings = policy?.settings ?? {};
    const latest = {
      url: settings.activitywatch?.base_url,
      windowBucket: settings.activitywatch?.window_bucket,
      afkBucket: settings.activitywatch?.afk_bucket,
      strategy: settings.enforcement?.strategy,
      unblock: settings.enforcement?.restore_on_unblock ? 'restore' : 'leave hidden',
      shutdown: settings.enforcement?.restore_on_shutdown ? 'restore' : 'leave hidden',
      apiKey: policy?.retain_api_key ? 'saved' : 'not saved',
      clearKey: policy?.retain_api_key ? 'saved' : 'not saved',
    };
    const values = [...(preferenceReview ?? [])].map(name => `${name}: ${latest[name] ?? 'not set'}`);
    message(pref('#prefs-conflict'), values.length ? `Latest saved values — ${values.join(' · ')}. Edit each field to confirm your changes.` : '');
  }

  function renderDiagnostics() {
    const manual = Boolean(status?.manual_focus_enabled);
    const issue = edits.size || siteEdits.size ? 'Save distraction changes before starting Focus.' : focusStartIssue(policyAvailable ? policy : null, status, {requireTargets: true});
    const button = pref('#manual-focus');
    button.textContent = manual ? 'Turn off' : 'Turn on';
    button.disabled = applying || !status || (!manual && Boolean(issue));
    const hint = manual && (timer?.focus_mode?.phase === 'running' || (timer?.mode === 'focus' && timer?.phase === 'running'))
      ? 'A running timer will keep its Focus restrictions when Manual Focus ends.'
      : !manual && issue ? issue : 'Restrict selected apps and websites independently of the timer.';
    message(pref('#manual-hint'), hint);
    const monitor = (enabled, healthy) => !status ? 'Unavailable' : !enabled ? 'No limits configured' : healthy ? 'Monitoring' : 'Waiting for ActivityWatch';
    const values = [
      ['Daemon', status?.daemon_running ? 'Connected' : 'Unavailable'],
      ['Desktop backend', status ? `${status.backend} · ${status.backend_healthy ? 'Healthy' : 'Unavailable'}` : 'Unavailable'],
      ['Window enforcement', status?.enforcement_available ? 'Available' : 'Unavailable'],
      ['Close windows during Focus', status?.focus_enforcement_available ? 'Available' : 'Unavailable'],
      ['Application limits', monitor(status?.budget_monitor_enabled, status?.budget_monitor_healthy)],
      ['Website limits', monitor(status?.website_budget_enabled, status?.website_budget_healthy)],
      ['Brave website rules', status ? websiteEnforcementLabel(status) || 'Applied' : 'Unavailable'],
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
        ...(reviewRequired.get('apps')?.has(`${key}:focus`) ? [`Latest saved Focus: ${(policy?.focus_apps ?? []).includes(key) ? 'selected' : 'off'}`] : []),
        ...(reviewRequired.get('apps')?.has(`${key}:limit`) ? [`Latest saved limit: ${policy?.daily_limits?.[key] ? `${policy.daily_limits[key] / 60} min/day` : 'off'}`] : []),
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
    saveApps.disabled = applying || !status || !policy || !policyAvailable || !edits.size || Boolean(reviewRequired.get('apps')?.size);
    for (const button of distractions.querySelectorAll('[data-filter]')) button.setAttribute('aria-pressed', String(button.dataset.filter === filter));
  }

  function edit(key, change) {
    const draft = { ...edits.get(key), ...change };
    const seconds = policy?.daily_limits?.[key];
    const touched = [];
    if (change.focus !== undefined) touched.push(`${key}:focus`);
    if (change.limitMinutes !== undefined) touched.push(`${key}:limit`);
    captureDraft('apps', touched);
    if (draft.focus === (policy?.focus_apps ?? []).includes(key)) delete draft.focus;
    if (!draft.invalid && draft.limitMinutes === (seconds ? String(seconds / 60) : '')) delete draft.limitMinutes;
    if (!draft.invalid) delete draft.invalid;
    if (Object.keys(draft).length) edits.set(key, draft);
    else edits.delete(key);
    if (!edits.size) draftRevisions.delete('apps');
    const appReview = reviewRequired.get('apps');
    message(appMessage, appReview?.size ? `Review the latest saved values shown on the rows and edit each affected field (${appReview.size} left).` : edits.size ? 'Unsaved changes' : '');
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
    if (websitesVisible) {
      renderSites();
      void loadWebsites();
    }
  }

  function showDistractions(visible) {
    websitesVisible = visible;
    if (visible) {
      renderSites();
      void loadWebsites();
    }
  }

  function captureDraft(kind, touched = []) {
    if (!draftRevisions.has(kind) && Number.isSafeInteger(policy?.revision)) draftRevisions.set(kind, policy.revision);
    const pending = reviewRequired.get(kind);
    if (!pending) return;
    for (const field of touched) pending.delete(field);
    if (!pending.size) reviewRequired.delete(kind);
  }

  async function putPolicy(kind, next, retain) {
    const revision = draftRevisions.get(kind);
    if (!Number.isSafeInteger(revision)) throw new Error('Review the latest saved values and edit every changed field before saving.');
    try {
      policy = await api('/api/policy', {method: 'PUT', body: {...next, retain_api_key: retain, expected_revision: revision}});
    } catch (error) {
      if (error.status !== 409) throw error;
      draftRevisions.delete(kind);
      const current = await refresh();
      if (!current?.policyAvailable || !Number.isSafeInteger(current.policy?.revision)) {
        throw new Error('Settings changed elsewhere. The latest settings could not be loaded. Your edits are still here.');
      }
      policy = current.policy;
      const fields = kind === 'apps'
        ? [...edits].flatMap(([key, draft]) => [
          ...(draft.focus !== undefined ? [`${key}:focus`] : []),
          ...(draft.limitMinutes !== undefined ? [`${key}:limit`] : []),
        ])
        : kind === 'sites'
          ? [...siteEdits].flatMap(([host, draft]) => [
            ...(draft.focus !== undefined ? [`${host}:focus`] : []),
            ...(draft.limitMinutes !== undefined ? [`${host}:limit`] : []),
          ])
          : [...prefsEdits];
      if (fields.length) reviewRequired.set(kind, new Set(fields));
      else reviewRequired.delete(kind);
      throw new Error('Settings changed elsewhere. Your edits are kept; review the latest saved values shown on this page and edit each changed field to confirm.');
    }
    draftRevisions.delete(kind);
    reviewRequired.delete(kind);
  }

  app('#site-add-form').addEventListener('submit', (event) => {
    event.preventDefault();
    const input = app('#site-host');
    try {
      const writeAvailability = policyWriteAvailability(status, policyAvailable);
      if (!writeAvailability.available) throw new Error(writeAvailability.reason);
      const [host] = normalizePolicy({version: 1, focus_sites: [input.value]}, []).focus_sites;
      if (!siteRows.has(host)) addedSites.add(host);
      input.value = '';
      renderSites();
      siteRows.get(host)?.toggle.focus();
      message(siteMessage, siteEdits.size ? 'Unsaved changes' : '');
    } catch (error) { message(siteMessage, error.message, true); }
  });
  saveSites.addEventListener('click', () => policyAction(siteMessage, async () => {
    const next = normalizePolicy(applySiteEdits(policy, siteEdits), status.app_profiles);
    await putPolicy('sites', next, Boolean(policy.retain_api_key));
    siteEdits.clear(); await refresh(); message(siteMessage, 'Website rules saved.');
  }));

  async function policyAction(target, action) {
    const writeAvailability = policyWriteAvailability(status, policyAvailable);
    if (applying || !writeAvailability.available || !policy) {
      if (!applying) message(target, writeAvailability.reason || 'Settings are unavailable. Reload after the daemon reconnects before saving.', true);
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
    await putPolicy('apps', next, Boolean(policy.retain_api_key));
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
    prefsEdits.add(event.target.name);
    const touched = [event.target.name];
    if (event.target === fields.apiKey && fields.apiKey.value.trim()) {
      fields.clearKey.checked = false;
      prefsEdits.add('clearKey');
      touched.push('clearKey');
    }
    if (event.target === fields.clearKey && fields.clearKey.checked) {
      fields.apiKey.value = '';
      prefsEdits.add('apiKey');
      touched.push('apiKey');
    }
    captureDraft('preferences', touched);
    keyHint();
    const preferenceReview = reviewRequired.get('preferences');
    message(prefs.querySelector('.pg-message'), preferenceReview?.size ? `Review the latest saved values below and edit each affected field (${preferenceReview.size} left).` : 'Unsaved changes');
    renderForms();
  });
  prefs.addEventListener('submit', (event) => {
    event.preventDefault();
    const target = prefs.querySelector('.pg-message');
    policyAction(target, async () => {
      const saved = policy.settings;
      const value = (name, fallback) => prefsEdits.has(name) ? fields[name].value : fallback;
      const checked = (name, fallback) => prefsEdits.has(name) ? fields[name].checked : fallback;
      const clearKey = checked('clearKey', false);
      const next = normalizePolicy({ ...policy, settings: {
        activitywatch: { base_url: value('url', saved.activitywatch?.base_url),
          window_bucket: value('windowBucket', saved.activitywatch?.window_bucket),
          afk_bucket: value('afkBucket', saved.activitywatch?.afk_bucket), api_key: clearKey ? null : value('apiKey', null) },
        enforcement: { strategy: value('strategy', saved.enforcement?.strategy),
          restore_on_unblock: checked('unblock', saved.enforcement?.restore_on_unblock),
          restore_on_shutdown: checked('shutdown', saved.enforcement?.restore_on_shutdown) },
      } }, status.app_profiles);
      const retain = Boolean(policy.retain_api_key && !clearKey &&
        next.settings.activitywatch.base_url === policy.settings.activitywatch.base_url);
      await putPolicy('preferences', next, retain);
      prefsEdits.clear();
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

  return { update, editLimit, showSelected, showDistractions, hasUnsavedDistractions: () => Boolean(edits.size || siteEdits.size) };
}
