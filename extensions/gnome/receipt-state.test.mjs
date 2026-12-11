import test from 'node:test';
import assert from 'node:assert/strict';
import {
  MAX_RECEIPTS,
  SHARED_STATE_PROPERTY,
  getSharedReceiptState,
  rememberReceipt,
} from './receipt-state.js';

const runtimeId = '11111111-1111-4111-8111-111111111111';
const sessionId = '22222222-2222-4222-8222-222222222222';

function makeUuidFactory(values = [runtimeId, sessionId]) {
  let index = 0;
  return () => values[index++];
}

function receipt(session, sequence, priorMinimized = false) {
  return {
    protocol_version: 2,
    session_id: session,
    window_id: `gnome:${session}:${sequence}`,
    prior_minimized: priorMinimized,
    changed: !priorMinimized,
  };
}

test('a same-process extension reload recovers its shared session and receipts', () => {
  const shellGlobal = {};
  const state = getSharedReceiptState(shellGlobal, makeUuidFactory());
  rememberReceipt(state, receipt(state.session_id, 42));

  const reloaded = getSharedReceiptState(shellGlobal, () => assert.fail('must reuse process state'));

  assert.strictEqual(reloaded, state);
  assert.equal(reloaded.runtime_id, runtimeId);
  assert.equal(reloaded.session_id, sessionId);
  assert.deepEqual([...reloaded.receipts.values()], [receipt(sessionId, 42)]);
});

test('a fresh Shell global starts a new process scope without stale window IDs', () => {
  const firstShell = {};
  const first = getSharedReceiptState(firstShell, makeUuidFactory());
  rememberReceipt(first, receipt(first.session_id, 7));

  const nextShell = {};
  const next = getSharedReceiptState(nextShell, makeUuidFactory([
    '33333333-3333-4333-8333-333333333333',
    '44444444-4444-4444-8444-444444444444',
  ]));

  assert.notEqual(next.runtime_id, first.runtime_id);
  assert.notEqual(next.session_id, first.session_id);
  assert.equal(next.receipts.size, 0);
});

test('invalid shared state is discarded instead of restoring untrusted IDs', () => {
  const shellGlobal = {
    [SHARED_STATE_PROPERTY]: {
      version: 99,
      runtime_id: runtimeId,
      session_id: sessionId,
      receipts: new Map([[`gnome:${sessionId}:4`, receipt(sessionId, 4)]]),
    },
  };
  const nextRuntimeId = '33333333-3333-4333-8333-333333333333';
  const nextSessionId = '44444444-4444-4444-8444-444444444444';

  const state = getSharedReceiptState(shellGlobal, makeUuidFactory([nextRuntimeId, nextSessionId]));

  assert.equal(state.runtime_id, nextRuntimeId);
  assert.equal(state.session_id, nextSessionId);
  assert.equal(state.receipts.size, 0);
});

test('receipt identities and minimized-state ownership are validated', () => {
  const shellGlobal = {};
  const state = getSharedReceiptState(shellGlobal, makeUuidFactory());

  assert.throws(() => rememberReceipt(state, {...receipt(state.session_id, 8), changed: false}), /invalid/);
  assert.throws(() => rememberReceipt(state, {...receipt(state.session_id, 8), session_id: runtimeId}), /invalid/);
  assert.throws(() => rememberReceipt(state, {...receipt(state.session_id, 8), window_id: `gnome:${state.session_id}:08`}), /invalid/);

  const alreadyMinimized = receipt(state.session_id, 9, true);
  assert.deepEqual(rememberReceipt(state, alreadyMinimized), alreadyMinimized);
  assert.equal(state.receipts.size, 1);
});

test('shared state has a strict receipt-count bound', () => {
  const shellGlobal = {};
  const state = getSharedReceiptState(shellGlobal, makeUuidFactory());
  for (let sequence = 0; sequence < MAX_RECEIPTS; sequence++)
    rememberReceipt(state, receipt(state.session_id, sequence));

  assert.throws(() => rememberReceipt(state, receipt(state.session_id, MAX_RECEIPTS)), /too many/);
});
