import test from 'node:test';
import assert from 'node:assert/strict';
import { samePolicy, focusElapsed, clockText, focusStartConflict, restoredTimerView, timerRemaining, usageRows } from './dashboard.mjs';

test('running timer follows its daemon deadline and clamps at zero', () => {
  const timer = { phase: 'running', deadline_ms: 10_000, remaining_ms: 9_000, duration_ms: 10_000 };
  assert.equal(timerRemaining(timer, 4_250), 5_750);
  assert.equal(timerRemaining(timer, 12_000), 0);
});

test('paused timer holds its persisted remaining time', () => {
  const timer = { phase: 'paused', deadline_ms: null, remaining_ms: 25_250, duration_ms: 60_000 };
  assert.equal(timerRemaining(timer, 90_000), 25_250);
});

test('timer view restores the active or previously selected session', () => {
  assert.equal(restoredTimerView({
    phase: 'idle',
    focus_mode: {phase: 'running'},
    selected_view: 'pomodoro',
  }), 'focus_mode');
  assert.equal(restoredTimerView({
    phase: 'running',
    focus_mode: {phase: 'idle'},
    selected_view: 'focus_mode',
  }), 'pomodoro');
  assert.equal(restoredTimerView({
    phase: 'completed',
    focus_mode: {phase: 'completed'},
    selected_view: 'focus_mode',
  }), 'focus_mode');
  assert.equal(restoredTimerView({
    phase: 'completed',
    focus_mode: {phase: 'completed'},
    selected_view: 'invalid',
  }), 'pomodoro');
});

test('focus timer views prevent starting overlapping focus sessions', () => {
  const timer = {
    mode: 'focus',
    phase: 'paused',
    focus_mode: { phase: 'idle' },
  };
  assert.match(focusStartConflict(timer, 'focus_mode'), /End the Pomodoro session/);
  assert.equal(focusStartConflict(timer, 'pomodoro'), '');

  timer.phase = 'idle';
  timer.focus_mode.phase = 'paused';
  assert.match(focusStartConflict(timer, 'pomodoro'), /End Focus Mode/);
  assert.equal(focusStartConflict(timer, 'focus_mode'), '');

  timer.mode = 'short_break';
  timer.phase = 'idle';
  assert.equal(focusStartConflict(timer, 'pomodoro'), '');
});

test('timer display rounds up to a readable second', () => {
  assert.equal(clockText(60_001), '01:01');
  assert.equal(clockText(999), '00:01');
  assert.equal(clockText(0), '00:00');
});

test('ActivityWatch application aliases map to selected profiles and limits', () => {
  const rows = usageRows(
    [{ app: 'org.mozilla.firefox', seconds: 900 }, { app: 'Unknown', seconds: 125 }],
    [{ key: 'firefox', name: 'Firefox', aliases: ['org.mozilla.firefox'] }],
    { firefox: 1800 },
  );
  assert.deepEqual(rows, [
    { key: 'firefox', name: 'Firefox', seconds: 900, limit: 1800 },
    { key: undefined, name: 'Unknown', seconds: 125, limit: null },
  ]);
});

test('elapsed time includes response latency only while running', () => {
  const clock = {elapsed_ms: 5000, phase: 'running'};
  assert.equal(focusElapsed(clock, 1000, 1700), 5700);
  assert.equal(focusElapsed({...clock, phase: 'paused'}, 1000, 1700), 5000);
});

test('policy cache requires matching published revisions', () => {
  assert.equal(samePolicy({policy_revision: 0}, {revision: 0}), true);
  assert.equal(samePolicy({policy_revision: 1}, {revision: 0}), false);
  assert.equal(samePolicy({}, {}), false);
});
