import { createPages } from './pages.mjs';
import { focusStartIssue, websiteEnforcementLabel } from './dashboard-core.mjs';

const $ = (id) => document.getElementById(id);
const modes = { focus: 'Focus', short_break: 'Short break', long_break: 'Long break' };
const routes = ['focus', 'distractions', 'activity', 'settings'];
const svgNS = 'http://www.w3.org/2000/svg';

export function timerRemaining(timer, now = Date.now()) {
  const remaining = timer.phase === 'running' ? timer.deadline_ms - now : timer.remaining_ms;
  return Math.max(0, Math.min(timer.duration_ms, remaining));
}

export function clockText(milliseconds) {
  const seconds = Math.ceil(milliseconds / 1000);
  return `${String(Math.floor(seconds / 60)).padStart(2, '0')}:${String(seconds % 60).padStart(2, '0')}`;
}

const sessionIsActive = (clock) => clock?.phase === 'running' || clock?.phase === 'paused';

export function restoredTimerView(timer) {
  if (sessionIsActive(timer?.focus_mode)) return 'focus_mode';
  if (sessionIsActive(timer)) return 'pomodoro';
  return timer?.selected_view === 'focus_mode' ? 'focus_mode' : 'pomodoro';
}

export function focusStartConflict(timer, timerView) {
  if (!timer) return '';
  const clock = timerView === 'focus_mode' ? timer.focus_mode : timer;
  if (!['idle', 'completed'].includes(clock?.phase)) return '';
  if (timerView === 'focus_mode' && timer.mode === 'focus' && sessionIsActive(timer)) {
    return 'End the Pomodoro session before starting Focus Mode.';
  }
  if (timerView !== 'focus_mode' && timer.mode === 'focus' && sessionIsActive(timer.focus_mode)) {
    return 'End Focus Mode before starting a Pomodoro session.';
  }
  return '';
}

function duration(seconds) {
  if (seconds > 0 && seconds < 60) return '<1m';
  const minutes = Math.floor(seconds / 60);
  if (minutes < 60) return `${minutes}m`;
  return `${Math.floor(minutes / 60)}h${minutes % 60 ? ` ${minutes % 60}m` : ''}`;
}

export function usageRows(usage, profiles, limits) {
  const byAlias = new Map();
  const byKey = new Map(profiles.map(profile => [profile.key, profile]));
  for (const profile of profiles) {
    const shared = new Set((profile.ambiguous_aliases ?? []).map(alias => alias.toLowerCase()));
    for (const alias of profile.aliases ?? []) {
      const id = alias.toLowerCase();
      if (shared.has(id) || (byAlias.has(id) && byAlias.get(id) !== profile)) byAlias.set(id, null);
      else byAlias.set(id, profile);
    }
  }
  const rows = new Map();
  for (const [key, limit] of Object.entries(limits)) {
    rows.set(`profile:${key}`, {key, name: byKey.get(key)?.name || key, seconds: 0, limit});
  }
  for (const item of usage) {
    const alias = item.app.toLowerCase();
    const profile = byAlias.get(alias);
    const id = profile ? `profile:${profile.key}` : `app:${alias}`;
    const row = rows.get(id) ?? {key: profile?.key, name: profile?.name || item.app, seconds: 0, limit: null};
    row.seconds += item.seconds;
    rows.set(id, row);
  }
  return [...rows.values()].sort((a, b) => b.seconds - a.seconds || a.name.localeCompare(b.name));
}

async function api(path, options = {}) {
  const body = typeof options.body === 'object' && options.body !== null ? JSON.stringify(options.body) : options.body;
  let response;
  try {
    response = await fetch(path, {
      ...options, body, credentials: 'same-origin', cache: 'no-store',
      headers: { Accept: 'application/json', ...(body ? {'Content-Type': 'application/json'} : {}), ...options.headers },
    });
  } catch {
    throw new Error('Cannot reach aw-limiter. Check that the daemon is running.');
  }
  const result = response.headers.get('content-type')?.includes('application/json') ? await response.json() : null;
  if (!response.ok) {
    const error = new Error(result?.error || `Request failed (HTTP ${response.status}).`);
    error.status = response.status;
    throw error;
  }
  return result;
}

function element(tag, className, value) {
  const node = document.createElement(tag);
  if (className) node.className = className;
  if (value !== undefined) node.textContent = value;
  return node;
}

function message(id, value) {
  const node = $(id);
  if (node.textContent !== value) node.textContent = value;
  node.hidden = !value;
}

function startDashboard() {
  let route;
  let timer = null;
  let timerView = 'pomodoro';
  let timerViewResolved = false;

  let status = null;
  let policy = null;
  let policyAvailable = false;
  let timerBusy = false;
  let requestVersion = 0;
  let pollPending = false;
  let expiredDeadline = null;
  let usage = null;
  let usagePending = false;
  let usageSignature = '';
  let weekSignature = '';
  const pages = createPages({distractions: $('distractions'), settings: $('settings'), api, refresh, navigate});

  function navigate(next) {
    if (!routes.includes(next)) return;
    if (location.hash !== `#${next}`) history.pushState(null, '', `#${next}`);
    showRoute(next);
  }

  function showRoute(next) {
    if (next === route) return;
    const previousRoute = route;
    route = next;
    for (const id of routes) $(id).hidden = route !== id;
    for (const link of document.querySelectorAll('[data-route]')) {
      if (link.dataset.route === route) link.setAttribute('aria-current', 'page');
      else link.removeAttribute('aria-current');
    }
    document.title = `${route[0].toUpperCase() + route.slice(1)} · aw-limiter`;
    $('workspace').scrollTop = 0;
    window.scrollTo(0, 0);
    if (previousRoute) $('workspace').focus({preventScroll: true});
    pages.showDistractions(route === 'distractions');
    if (route === 'activity') { renderActivity(); void refreshUsage(); }
  }

  function routeFromHash() {
    const hash = location.hash.slice(1);
    if (routes.includes(hash)) showRoute(hash);
    else if (!hash || !route) showRoute('focus');
  }

  function drawCountdown() {
    if (!timer) return;
    const focusMode = timerView === 'focus_mode';
    const clock = focusMode ? timer.focus_mode : timer;
    if (!clock) return;
    const focusTimer = focusMode && clock.mode === 'timer';
    const remaining = focusTimer
      ? focusElapsed(clock, timer.sampled_at_ms)
      : timerRemaining(clock);
    const label = clockText(remaining);
    if ($('countdown').textContent !== label) $('countdown').textContent = label;
    $('countdown').setAttribute('aria-label', focusTimer ? 'Focus Mode elapsed time' : focusMode ? 'Focus Mode time remaining' : 'Time remaining');
    const progress = focusTimer ? 100 : clock.duration_ms ? 100 * (1 - remaining / clock.duration_ms) : 0;
    $('timer-progress').setAttribute('stroke-dashoffset', progress);
    if (!focusTimer && remaining === 0 && clock.phase === 'running' && expiredDeadline !== clock.deadline_ms && !timerBusy) {
      expiredDeadline = clock.deadline_ms;
      void refresh();
    }
  }

  function renderFocus() {
    const online = Boolean(status?.daemon_running);
    $('daemon-status').textContent = online ? 'Daemon online' : 'Daemon unavailable';
    $('daemon-dot').classList.toggle('online', online);
    const focusMode = timerView === 'focus_mode';
    const clock = focusMode ? timer?.focus_mode : timer;
    const phase = clock?.phase;
    const active = phase === 'running' || phase === 'paused';
    for (const button of document.querySelectorAll('[data-timer-view]')) {
      button.setAttribute('aria-pressed', String(button.dataset.timerView === timerView));
      button.disabled = timerBusy || !timer;
    }
    $('pomodoro-mode-picker').hidden = focusMode;
    $('focus-mode-picker').hidden = !focusMode;
    for (const button of document.querySelectorAll('[data-focus-mode]')) {
      button.setAttribute('aria-pressed', String(button.dataset.focusMode === (timer?.focus_mode?.mode ?? 'timer')));
      button.disabled = timerBusy || !timer || active;
    }
    const names = policy?.focus_apps ?? status?.focus_apps;
    const siteCount = policy?.focus_sites?.length ?? 0;
    $('selected-summary').textContent = names ? `${names.length} ${names.length === 1 ? 'app' : 'apps'} · ${siteCount} ${siteCount === 1 ? 'site' : 'sites'} selected` : 'Selection unavailable';
    for (const button of document.querySelectorAll('[data-mode]')) {
      button.setAttribute('aria-pressed', String(button.dataset.mode === (timer?.mode ?? 'focus')));
      button.disabled = timerBusy || !timer || active;
    }
    const startsFocus = ['idle', 'completed'].includes(phase) && (focusMode || timer?.mode === 'focus');
    const startIssue = startsFocus && clock ? (pages.hasUnsavedDistractions() ? 'Save distraction changes before starting Focus.'
      : focusStartIssue(policyAvailable ? policy : null, status, {requireTargets: focusMode})) : '';
    const startConflict = startsFocus ? focusStartConflict(timer, timerView) : '';
    $('timer-primary').disabled = timerBusy || !clock || Boolean(startIssue) || Boolean(startConflict);
    const otherTimer = focusMode ? (timer?.mode === 'focus' && sessionIsActive(timer) ? 'Pomodoro' : '')
      : sessionIsActive(timer?.focus_mode) ? 'Focus Mode' : '';
    const otherSources = [otherTimer, status?.manual_focus_enabled ? 'Manual Focus' : ''].filter(Boolean);
    const activeIssue = (sessionIsActive(timer?.focus_mode) || (timer?.mode === 'focus' && sessionIsActive(timer)) || status?.manual_focus_enabled)
      ? status?.focus_error || (siteCount ? websiteEnforcementLabel(status) : '') : '';
    message('focus-hint', [startConflict || startIssue || activeIssue, otherSources.length ? `Also keeping Focus active: ${otherSources.join(' and ')}.` : ''].filter(Boolean).join(' '));
    $('timer-reset').hidden = false;
    $('timer-reset').disabled = timerBusy || !clock || phase === 'idle';
    $('timer-end').hidden = !active;
    $('timer-end').disabled = timerBusy;
    if (!timer) {
      $('countdown').textContent = '--:--';
      $('timer-phase').textContent = 'Timer unavailable';
      $('focus-today').textContent = '—';
      $('sessions-today').textContent = '— sessions';
      return;
    }
    const isFocus = focusMode || timer.mode === 'focus';
    const phaseLabel = focusMode ? ({
      idle: 'Ready to focus',
      running: 'Focusing',
      paused: 'Paused',
      completed: 'Focus session ended',
    }[phase] ?? 'Ready') : ({idle: isFocus ? 'Ready to focus' : 'Ready for a break', paused: 'Paused', running: isFocus ? 'Focusing' : modes[timer.mode], completed: isFocus ? 'Focus session complete' : 'Break complete'}[phase]);
    if ($('timer-phase').textContent !== phaseLabel) $('timer-phase').textContent = phaseLabel;
    $('primary-label').textContent = phase === 'running' ? 'Pause' : phase === 'paused' ? 'Resume' : focusMode ? 'Start Focus Mode' : isFocus ? 'Start focus' : 'Start break';
    $('primary-glyph').setAttribute('href', phase === 'running' ? '#i-pause' : '#i-play');
    $('dial-glyph').setAttribute('href', phase === 'completed' ? '#i-check' : isFocus ? '#i-focus' : '#i-cup');
    $('focus-today').textContent = duration(timer.today.focus_seconds);
    $('sessions-today').textContent = `${timer.today.completed} ${timer.today.completed === 1 ? 'session' : 'sessions'} completed`;
    drawCountdown();
  }

  function renderWeek() {
    const signature = JSON.stringify([timer?.week, timer?.today.date]);
    if (signature === weekSignature) return;
    weekSignature = signature;
    const chart = $('week-chart');
    chart.replaceChildren();
    const week = timer?.week ?? [];
    const total = week.reduce((sum, day) => sum + day.focus_seconds, 0);
    $('weekly-total').textContent = timer ? `${duration(total)} total` : 'Unavailable';
    $('week-empty').hidden = !timer || total > 0;
    const peak = Math.max(...week.map(day => day.focus_seconds), 1);
    for (const day of week) {
      const date = new Date(`${day.date}T12:00:00`);
      const column = element('div', `chart-day${day.date === timer.today.date ? ' current' : ''}`);
      const chartBar = document.createElementNS(svgNS, 'svg');
      chartBar.setAttribute('viewBox', '0 0 30 65');
      chartBar.setAttribute('aria-hidden', 'true');
      const bar = document.createElementNS(svgNS, 'rect');
      const height = Math.max(2, 64 * day.focus_seconds / peak);
      for (const [key, val] of Object.entries({x: 2, y: 65-height, width: 26, height, rx: 2})) bar.setAttribute(key, val);
      chartBar.append(bar);
      column.title = `${date.toLocaleDateString(undefined, {month:'short', day:'numeric'})} · ${duration(day.focus_seconds)}`;
      column.append(element('span', 'day-value', duration(day.focus_seconds)), chartBar, element('span', '', date.toLocaleDateString(undefined, {weekday:'short'})));
      chart.append(column);
    }
  }

  function renderUsage() {
    const root = $('usage-list');
    const rows = usage && !usage.error ? usageRows(usage.usage, status?.app_profiles ?? [], policy?.daily_limits ?? {}) : [];
    const signature = JSON.stringify([rows, usage?.error, Boolean(usage)]);
    if (usageSignature === signature) return;
    usageSignature = signature;
    if (!usage || usage.error || !rows.length) {
      root.textContent = usage?.error || (usage ? 'No active app time recorded today.' : 'Loading usage…');
      return;
    }
    root.replaceChildren(...rows.map(row => {
      const item = element('div', 'usage-row');
      const app = element('div', 'usage-app');
      app.append(element('span', 'usage-name', row.name));
      if (row.limit) {
        const meter = element('span', 'usage-meter');
        const progress = element('span', 'usage-progress');
        const used = Math.min(row.seconds, row.limit);
        meter.setAttribute('role', 'progressbar');
        meter.setAttribute('aria-label', row.name + ' daily limit');
        meter.setAttribute('aria-valuemin', '0');
        meter.setAttribute('aria-valuemax', String(row.limit));
        meter.setAttribute('aria-valuenow', String(used));
        progress.style.width = String(100 * used / row.limit) + '%';
        meter.append(progress);
        app.append(meter);
      }
      const limit = element('button', 'usage-limit', row.limit ? duration(Math.max(0, row.limit - row.seconds)) + ' left' : row.key ? 'Set limit' : 'No limit');
      limit.type = 'button';
      limit.disabled = !row.key;
      limit.setAttribute('aria-label', row.name + ': ' + limit.textContent + (row.key ? ', edit daily limit' : ''));
      limit.addEventListener('click', () => pages.editLimit(row.key));
      item.append(app, element('span', 'usage-value', duration(row.seconds)), limit);
      return item;
    }));
  }

  function renderActivity() {
    $('activity-time').textContent = timer ? duration(timer.today.focus_seconds) : '—';
    $('activity-completed').textContent = timer?.today.completed ?? '—';
    renderWeek();
    renderUsage();
    const items = new Set([...(status?.blocked_apps ?? []), ...(status?.budget_blocked ?? []), ...(status?.focus_enabled ? status.focus_apps ?? [] : [])]);
    const sites = status?.website_enforcement?.state === 'applied'
      ? new Set([...(status.website_budget_blocked ?? []), ...(status.focus_enabled ? policy?.focus_sites ?? [] : [])]) : new Set();
    const target = $('restricted-apps');
    if (items.size || sites.size) {
      const names = new Map((status?.app_profiles ?? []).map(profile => [profile.key, profile.name]));
      target.replaceChildren(...[...items].map(key => element('span', 'chip', names.get(key) || key)),
        ...[...sites].map(host => element('span', 'chip', host)));
    } else target.textContent = status ? 'No apps or websites are currently restricted.' : 'Restriction status unavailable.';
  }

  async function refreshUsage() {
    if (usagePending || route !== 'activity') return;
    usagePending = true;
    $('refresh-usage').disabled = true;
    try { usage = await api('/api/usage'); }
    catch (error) { usage = {error: error.message}; }
    finally { usagePending = false; $('refresh-usage').disabled = false; renderUsage(); }
  }

  async function refresh() {
    const version = ++requestVersion;
    const statusRequest = api('/api/status');
    const policyRequest = statusRequest.then(
      current => policyAvailable && samePolicy(current, policy) ? policy : api('/api/policy'),
      () => api('/api/policy'),
    );
    const results = await Promise.allSettled([statusRequest, policyRequest, api('/api/timer')]);
    if (version !== requestVersion) return;
    status = results[0].status === 'fulfilled' ? results[0].value : null;
    policyAvailable = results[1].status === 'fulfilled';
    if (policyAvailable) policy = results[1].value;
    timer = results[2].status === 'fulfilled' ? results[2].value : null;
    if (!timerViewResolved && timer) {
      timerView = restoredTimerView(timer);
      timerViewResolved = true;
    }
    const failed = results.find(result => result.status === 'rejected');
    message('connection-error', failed?.reason?.message || '');
    const snapshot = {status, policy, timer, policyAvailable};
    pages.update(snapshot);
    renderFocus();
    if (route === 'activity') renderActivity();
    const today = new Date();
    for (const node of document.querySelectorAll('.today-date')) {
      node.textContent = today.toLocaleDateString(undefined, {weekday:'short', month:'short', day:'numeric'});
      node.dateTime = timer?.today.date ?? '';
    }
    return snapshot;
  }

  async function timerAction(action, value) {
    if (timerBusy || !timer) return;
    const argument = action === 'select_view' ? {view: value} : value ? {mode: value} : {};
    ++requestVersion;
    timerBusy = true;
    message('timer-error', '');
    renderFocus();
    try {
      timer = await api('/api/timer', {method:'POST', body:{action, ...argument}});
      renderFocus();
      await refresh();
    } catch (error) { message('timer-error', error.message); }
    finally { timerBusy = false; renderFocus(); }
  }

  $('timer-primary').addEventListener('click', () => {
    if (!timer) return;
    const phase = timerView === 'focus_mode' ? timer.focus_mode?.phase : timer.phase;
    if (timerView === 'focus_mode') {
      void timerAction(phase === 'running' ? 'pause_focus_mode' : phase === 'paused' ? 'resume_focus_mode' : 'start_focus_mode');
    } else if (phase === 'running') void timerAction('pause');
    else if (phase === 'paused') void timerAction('resume');
    else void timerAction('start', timer.mode);
  });
  $('timer-reset').addEventListener('click', () => void timerAction(timerView === 'focus_mode' ? 'reset_focus_mode' : 'reset'));
  $('timer-end').addEventListener('click', () => void timerAction(timerView === 'focus_mode' ? 'end_focus_mode' : 'end'));
  for (const button of document.querySelectorAll('[data-timer-view]')) {
    button.addEventListener('click', () => {
      const view = button.dataset.timerView;
      if (view !== timerView) {
        timerView = view;
        renderFocus();
        void timerAction('select_view', view);
      }
    });
  }
  for (const button of document.querySelectorAll('[data-focus-mode]')) button.addEventListener('click', () => {
    if (button.dataset.focusMode !== timer?.focus_mode?.mode) void timerAction('select_focus_mode', button.dataset.focusMode);
  });
  for (const button of document.querySelectorAll('[data-mode]')) button.addEventListener('click', () => {
    if (button.dataset.mode !== timer?.mode) void timerAction('select', button.dataset.mode);
  });
  $('manage-distractions').addEventListener('click', () => {
    if (policy?.focus_apps?.length) pages.showSelected();
    else navigate('distractions');
  });
  $('refresh-usage').addEventListener('click', refreshUsage);
  for (const link of document.querySelectorAll('[data-route], .brand')) link.addEventListener('click', event => {
    if (event.button !== 0 || event.ctrlKey || event.metaKey || event.shiftKey || event.altKey) return;
    event.preventDefault();
    navigate(link.dataset.route ?? 'focus');
  });
  window.addEventListener('popstate', routeFromHash);
  window.addEventListener('hashchange', routeFromHash);
  routeFromHash();
  void refresh();
  window.setInterval(drawCountdown, 1000);
  window.setInterval(async () => {
    if (document.hidden || timerBusy || pollPending) return;
    pollPending = true;
    try { await refresh(); } finally { pollPending = false; }
  }, 5000);
  window.setInterval(() => { if (!document.hidden) void refreshUsage(); }, 60000);
  document.addEventListener('visibilitychange', () => {
    if (!document.hidden && !timerBusy) { void refresh(); void refreshUsage(); }
  });
}

if (typeof document !== 'undefined') startDashboard();

export function samePolicy(status, cached) {
  return Number.isSafeInteger(status?.policy_revision) && cached?.revision === status.policy_revision;
}

export function focusElapsed(clock, sampledAt, now = Date.now()) {
  return clock.elapsed_ms + (clock.phase === 'running' ? Math.max(0, now - sampledAt) : 0);
}
