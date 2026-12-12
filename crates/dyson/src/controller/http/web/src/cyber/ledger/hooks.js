// React state for the ledger pages: the shared investigation list, the
// ledger status, an investigation's events (long-polled), and the operator's
// last-used investigation.
import React from 'react';
import { PAGE, getInvestigation, ledgerStatus, listEvents, listInvestigations } from './api.js';
import { onReadOnly } from './gate.js';
import { isLocalAnswer, mergeEvents } from './model.js';
import { whenVisible } from '../visible.js';

const sleep = ms => new Promise(resolve => setTimeout(resolve, ms));

// ── The investigation list, shared ──────────────────────────────────────

let shared = { list: null, error: null };
let loading = null;
const listeners = new Set();

function publish(next) {
  shared = next;
  for (const listener of listeners) listener(shared);
}

export function reloadInvestigations() {
  loading = listInvestigations()
    .then(list => publish({ list, error: null }))
    .catch(error => publish({ list: null, error }))
    .finally(() => { loading = null; });
  return loading;
}

export function __resetLedgerHooksForTests() {
  shared = { list: null, error: null };
  loading = null;
  statusState = { status: null, error: null };
}

/** `{ list, error, ready, local, reload }`: `local` when this page is not
 * the operator's (every ledger route answers it 404). */
export function useInvestigations() {
  const [state, setState] = React.useState(shared);
  React.useEffect(() => {
    listeners.add(setState);
    if (!shared.list && !shared.error && !loading) reloadInvestigations();
    return () => { listeners.delete(setState); };
  }, []);
  return {
    list: state.list,
    error: state.error,
    ready: Boolean(state.list || state.error),
    local: isLocalAnswer(state.error),
    reload: reloadInvestigations,
  };
}

/** The investigation `id` from the shared list (null until known). */
export function useInvestigationTitle(id) {
  const { list } = useInvestigations();
  return list?.find(i => i.id === id)?.title || null;
}

// ── The operator's last-used investigation ──────────────────────────────

const LAST_USED = 'glitch-investigation';

export function rememberedInvestigation() {
  try { return localStorage.getItem(LAST_USED) || ''; } catch { return ''; }
}

export function rememberInvestigation(id) {
  try {
    if (id) localStorage.setItem(LAST_USED, id);
    else localStorage.removeItem(LAST_USED);
  } catch { /* private mode: not remembered */ }
}

export function useInvestigationChoice() {
  const { list } = useInvestigations();
  const [chosen, setChosen] = React.useState(rememberedInvestigation);
  const [reads, setReadsState] = React.useState([]);
  const valid = Boolean(chosen && list?.some(i => i.id === chosen));
  const value = valid ? chosen : '';
  const setValue = React.useCallback(id => { rememberInvestigation(id); setChosen(id); setReadsState([]); }, []);
  const setReads = React.useCallback(ids => setReadsState(ids), []);
  const shownReads = value ? reads.filter(id => id !== value && list?.some(i => i.id === id)) : [];
  const readsKey = shownReads.join();
  const filing = React.useMemo(() => (value ? { investigation: value, ledgerRead: shownReads } : null), [value, readsKey]);
  return { value, setValue, reads: shownReads, setReads, list: list || [], available: Boolean(list), filing };
}

// ── Ledger status ───────────────────────────────────────────────────────

let statusState = { status: null, error: null };
const statusListeners = new Set();

export async function refreshLedgerStatus() {
  try { statusState = { status: await ledgerStatus(), error: null }; } catch (error) {
    statusState = { status: error.status === 404 ? null : statusState.status, error };
  }
  for (const listener of statusListeners) listener(statusState);
  return statusState;
}

onReadOnly(() => { refreshLedgerStatus(); });

/** `GET /api/cyber/ledger/status`: `{ status, error, local, refresh }`. */
export function useLedgerStatus() {
  const [state, setState] = React.useState(statusState);
  React.useEffect(() => {
    statusListeners.add(setState);
    refreshLedgerStatus();
    const timer = setInterval(() => { if (!document.hidden) refreshLedgerStatus(); }, 15000);
    return () => { clearInterval(timer); statusListeners.delete(setState); };
  }, []);
  return { ...state, local: isLocalAnswer(state.error), refresh: refreshLedgerStatus };
}

// ── An investigation and its events ─────────────────────────────────────

export function useInvestigation(id) {
  const [state, setState] = React.useState({ investigation: null, events: [], version: 0, error: null });
  const [nudge, setNudge] = React.useState(0);
  React.useEffect(() => {
    let live = true;
    const stop = new AbortController();
    let events = [];
    let version = 0;
    setState({ investigation: null, events: [], version: 0, error: null });
    (async () => {
      let investigation;
      try { investigation = await getInvestigation(id); } catch (error) {
        if (live) setState(s => ({ ...s, error }));
        return;
      }
      if (live) setState({ investigation, events, version, error: null });
      let failures = 0;
      let caughtUp = false;
      while (live) {
        if (!await whenVisible(stop.signal)) return;
        try {
          const after = events.length ? events[events.length - 1].seq : 0;
          const page = await listEvents(id, { after, wait: caughtUp ? 25 : 0, limit: PAGE });
          if (!live) return;
          failures = 0;
          const fresh = page.events || [];
          caughtUp = fresh.length < PAGE;
          if (fresh.length || version === 0) {
            events = mergeEvents(events, fresh);
            version += 1;
            investigation = await getInvestigation(id).catch(() => investigation);
            if (live) setState({ investigation, events, version, error: null });
          }
        } catch (error) {
          if (error.status === 404) { if (live) setState(s => ({ ...s, error })); return; }
          failures += 1;
          await sleep(Math.min(10000, 500 * 2 ** failures));
        }
      }
    })();
    return () => { live = false; stop.abort(); };
  }, [id, nudge]);
  const reload = React.useCallback(() => setNudge(n => n + 1), []);
  return { ...state, reload };
}

/** `load()` (a promise) whenever `key` changes: `{ value, error, reload }`. */
export function useLoaded(load, key) {
  const [state, setState] = React.useState({ value: null, error: null });
  const [nudge, setNudge] = React.useState(0);
  React.useEffect(() => {
    let live = true;
    load().then(value => live && setState({ value, error: null })).catch(error => live && setState(s => ({ value: s.value, error })));
    return () => { live = false; };
  }, [key, nudge]);
  return { ...state, reload: React.useCallback(() => setNudge(n => n + 1), []) };
}
