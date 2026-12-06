import { noteAnswer } from './ledger/gate.js';

// Cyber API client over Dyson's DysonClient (`_authedFetch`), carrying bearer
// auth and `X-Dyson-CSRF` automatically. Routes live under `/api/cyber/*`
// (dyson/crates/dyson/src/controller/http/routes/cyber.rs); Swarm-intercepted
// routes (`/_swarm/companion/v1`, `/_swarm/ledger/v1/attachments`) keep their
// same-origin paths.

let activeClient = null;

/** Bind the active DysonClient instance from `<ApiProvider>` so every cyber
 * HTTP call flows through Dyson's central authenticated fetch wrapper. */
export function setCyberClient(client) {
  activeClient = client || null;
}

export function getCyberClient() {
  return activeClient;
}

/** Same-origin authenticated fetch through DysonClient when bound, falling
 * back to `globalThis.fetch` with `X-Dyson-CSRF: 1` for standalone unit tests. */
export function cyberFetch(url, init) {
  if (activeClient && typeof activeClient.cyberFetch === 'function') {
    return activeClient.cyberFetch(url, init);
  }
  const headers = new Headers((init && init.headers) || {});
  if (!headers.has('x-dyson-csrf')) headers.set('x-dyson-csrf', '1');
  return fetch(url, { ...(init || {}), headers });
}

export async function api(path, body) {
  const response = await cyberFetch(path, body === undefined ? {} : {
    method: 'POST',
    headers: { 'Content-Type': 'application/json' },
    body: JSON.stringify(body),
  });
  const json = (response.headers.get('Content-Type') || '').includes('application/json');
  if (!response.ok) {
    const message = (json && (await response.json().catch(() => null))?.error) || `Request failed (${response.status})`;
    // A write refused because the ledger's gate closed: the status refreshes.
    if (body !== undefined) noteAnswer(response.status, message);
    throw Object.assign(new Error(message), { status: response.status });
  }
  return json ? response.json() : response.text();
}

/** For a write on a run: another user's answers 404, the same as a missing
 * one, and says so the way the ledger pages do. */
export const notMine = what => err => {
  if (err?.status === 404) throw Object.assign(new Error(`No such ${what}, or it is not yours.`), { status: 404 });
  throw err;
};

export const fileUrl = (id, file) => `/api/cyber/runs/${id}/file/${file.split('/').map(encodeURIComponent).join('/')}`;

export const ACTIVE = new Set(['running', 'cancelling']);

/** The active runs in `runs`, only `harness`'s when given. */
export const activeRuns = (runs, harness) =>
  (runs || []).filter(r => ACTIVE.has(r.status) && (!harness || r.harness === harness));

/** Why `harness` cannot start another run now, or '' when it can. Each tool
 * has its own limit (`max_concurrent` from /api/cyber/harnesses, at least 1);
 * other tools' runs never count. The server also caps the VM and says so if a
 * start goes over. */
export function toolBusy(harness, runs) {
  if (!harness) return '';
  const limit = harness.max_concurrent;
  if (activeRuns(runs, harness.id).length < limit) return '';
  return limit === 1 ? `${harness.label} is already running` : `${harness.label} has ${limit} runs active`;
}

// Status -> label and dyson-common-ui StatusBadge tone.
export const STATUS = {
  running: ['Running', 'accent'],
  cancelling: ['Cancelling', 'accent'],
  completed: ['No findings', 'ok'],
  findings: ['Findings', 'warn'],
  paused: ['Budget reached', 'warn'],
  failed: ['Failed', 'danger'],
  cancelled: ['Cancelled', 'neutral'],
  interrupted: ['Interrupted', 'neutral'],
};

/** A run's `[label, tone]`. A finished Report run wrote a report: it did
 * not look for findings, so "No findings" would be wrong. */
export function runStatus(run) {
  if (run.harness === 'report' && run.status === 'completed') return ['Report written', 'ok'];
  return STATUS[run.status] || [run.status, 'neutral'];
}

export const OUTCOMES = {
  findings: 'The harness reported findings. Review the reports for evidence.',
  completed: 'The test finished without reporting findings.',
  failed: 'The harness exited with an error. Check the output for the cause.',
  paused: 'The review stopped at its budget limit. Coverage is incomplete; partial output and reports are kept.',
  cancelled: 'This test was cancelled. Partial output and reports are kept.',
  interrupted: 'This test stopped when the testing service restarted.',
};

export function duration(run) {
  const seconds = Math.max(0, Math.round((run.finished_at || Date.now() / 1000) - run.started_at));
  const h = Math.floor(seconds / 3600), m = Math.floor(seconds % 3600 / 60), s = seconds % 60;
  return h ? `${h}h ${m}m` : m ? `${m}m ${s}s` : `${s}s`;
}

export function ago(seconds) {
  const s = Math.max(0, Date.now() / 1000 - seconds);
  if (s < 45) return 'just now';
  if (s < 3600) return `${Math.round(s / 60)}m ago`;
  if (s < 86400) return `${Math.round(s / 3600)}h ago`;
  if (s < 7 * 86400) return `${Math.round(s / 86400)}d ago`;
  return new Date(seconds * 1000).toLocaleDateString([], { dateStyle: 'medium' });
}

export const stamp = seconds => new Date(seconds * 1000).toLocaleString([], { dateStyle: 'medium', timeStyle: 'short' });
