// Waiting for the tab to be visible, for the long-polling loops: a hidden
// tab holds no request open.

/** Resolves `true` once the tab is visible (at once if it is), or `false`
 * when `signal` aborts first. Either way its listener is gone afterwards, so
 * an unmounted page never leaves one behind or wakes up to poll again. */
export function whenVisible(signal, doc = globalThis.document) {
  if (signal?.aborted) return Promise.resolve(false);
  if (!doc?.hidden) return Promise.resolve(true);
  return new Promise(resolve => {
    const done = visible => {
      doc.removeEventListener('visibilitychange', onChange);
      signal?.removeEventListener('abort', onAbort);
      resolve(visible);
    };
    const onChange = () => { if (!doc.hidden) done(true); };
    const onAbort = () => done(false);
    doc.addEventListener('visibilitychange', onChange);
    signal?.addEventListener('abort', onAbort, { once: true });
  });
}
