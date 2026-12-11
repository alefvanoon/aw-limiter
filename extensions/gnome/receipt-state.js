export const RECEIPT_PROTOCOL_VERSION = 2;
export const SHARED_STATE_VERSION = 1;
export const MAX_RECEIPTS = 256;
export const SHARED_STATE_PROPERTY = '__awLimiterGnomeReceiptStateV2';

const UUID_PATTERN = /^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/i;

function isRecord(value) {
  return value !== null && typeof value === 'object' && !Array.isArray(value);
}

function isUuid(value) {
  return typeof value === 'string' && UUID_PATTERN.test(value);
}

function normalizeReceipt(receipt, sessionId) {
  if (!isRecord(receipt) ||
      receipt.protocol_version !== RECEIPT_PROTOCOL_VERSION ||
      receipt.session_id !== sessionId ||
      typeof receipt.window_id !== 'string' ||
      typeof receipt.prior_minimized !== 'boolean' ||
      typeof receipt.changed !== 'boolean' ||
      receipt.changed === receipt.prior_minimized) {
    return null;
  }

  const prefix = `gnome:${sessionId}:`;
  if (!receipt.window_id.startsWith(prefix))
    return null;

  const sequenceText = receipt.window_id.slice(prefix.length);
  if (!/^(0|[1-9]\d*)$/.test(sequenceText) ||
      !Number.isSafeInteger(Number(sequenceText))) {
    return null;
  }

  return {
    protocol_version: RECEIPT_PROTOCOL_VERSION,
    session_id: sessionId,
    window_id: receipt.window_id,
    prior_minimized: receipt.prior_minimized,
    changed: receipt.changed,
  };
}

function validatedReceipts(receipts, sessionId) {
  if (!(receipts instanceof Map) || receipts.size > MAX_RECEIPTS)
    return null;

  const normalized = new Map();
  for (const [id, receipt] of receipts) {
    const value = normalizeReceipt(receipt, sessionId);
    if (value === null || id !== value.window_id)
      return null;
    normalized.set(id, value);
  }
  return normalized;
}

export function getSharedReceiptState(shellGlobal, createUuid) {
  const existing = shellGlobal[SHARED_STATE_PROPERTY];
  if (isRecord(existing) &&
      existing.version === SHARED_STATE_VERSION &&
      isUuid(existing.runtime_id) &&
      isUuid(existing.session_id)) {
    const receipts = validatedReceipts(existing.receipts, existing.session_id);
    if (receipts !== null) {
      existing.receipts = receipts;
      return existing;
    }
  }

  const runtimeId = createUuid();
  const sessionId = createUuid();
  if (!isUuid(runtimeId) || !isUuid(sessionId))
    throw new Error('GNOME receipt state requires valid runtime and session UUIDs');

  const state = {
    version: SHARED_STATE_VERSION,
    runtime_id: runtimeId,
    session_id: sessionId,
    receipts: new Map(),
  };
  shellGlobal[SHARED_STATE_PROPERTY] = state;
  if (shellGlobal[SHARED_STATE_PROPERTY] !== state)
    throw new Error('GNOME Shell cannot retain receipt state across extension reloads');
  return state;
}

export function rememberReceipt(state, receipt) {
  if (!isRecord(state) ||
      state.version !== SHARED_STATE_VERSION ||
      !isUuid(state.runtime_id) ||
      !isUuid(state.session_id) ||
      !(state.receipts instanceof Map)) {
    throw new Error('GNOME shared receipt state is invalid');
  }

  const value = normalizeReceipt(receipt, state.session_id);
  if (value === null)
    throw new Error('GNOME restore receipt is invalid');
  if (!state.receipts.has(value.window_id) && state.receipts.size >= MAX_RECEIPTS)
    throw new Error('GNOME receipt state has too many receipts');

  state.receipts.set(value.window_id, value);
  return value;
}
