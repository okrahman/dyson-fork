// The ledger's write gate can close after it opened (when state-sync reports a
// replay). Any write that comes back 409 "the board is read-only: ..." says
// so here, wherever it was made (ledger pages, run and conversation starts),
// and the shared ledger status (hooks.js) refreshes itself. Pure, no React.

const READ_ONLY = /^the board is read-only:\s*/i;
const listeners = new Set();

/** Whether an answer is the ledger's read-only refusal. */
export const isReadOnly = (status, message) => status === 409 && READ_ONLY.test(String(message || ''));

/** The reason in a read-only refusal, '' when there is none. */
export const readOnlyReason = message => String(message || '').replace(READ_ONLY, '');

/** Report a failed write's answer; listeners hear only read-only ones. */
export function noteAnswer(status, message) {
  if (!isReadOnly(status, message)) return false;
  for (const listener of listeners) listener(readOnlyReason(message));
  return true;
}

/** `listener(reason)` on every read-only refusal; returns the unsubscribe. */
export function onReadOnly(listener) {
  listeners.add(listener);
  return () => { listeners.delete(listener); };
}
