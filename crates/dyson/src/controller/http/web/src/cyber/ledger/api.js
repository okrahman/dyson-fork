// The investigation ledger's API (dyson routes/cyber.rs) and Swarm's
// attachment/companion routes (/_swarm/ledger/v1/attachments,
// /_swarm/companion/v1). Every request goes through Dyson's authenticated
// fetch wrapper (`cyberFetch`) carrying bearer auth and `X-Dyson-CSRF`.
import { cyberFetch } from '../api.js';
import { noteAnswer } from './gate.js';

/** A failed ledger or Swarm request: `status` (0 when the request never
 * got an answer), the server's `message`, and the parsed JSON `body`. */
export class LedgerError extends Error {
  constructor(status, message, body = null) {
    super(message);
    this.name = 'LedgerError';
    this.status = status;
    this.body = body;
  }
}

/** The message in an error body: Dyson writes `{"error": "<message>"}`,
 * Swarm `{"error": {"code", "message"}}`. */
export function errorText(body) {
  const error = body?.error;
  if (typeof error === 'string') return error;
  if (error && typeof error.message === 'string') return error.message;
  return '';
}

/** One request. GET without `body`; writes send JSON through Dyson's
 * authenticated client (`X-Dyson-CSRF` + bearer). Answers JSON, or text for
 * a `text/plain` answer. */
export async function request(path, { method = 'GET', body } = {}) {
  const init = method === 'GET' ? {} : {
    method,
    headers: { 'Content-Type': 'application/json' },
    body: JSON.stringify(body ?? {}),
  };
  let response;
  try { response = await cyberFetch(path, init); } catch (err) {
    throw new LedgerError(0, err?.message || 'The request did not reach Dyson');
  }
  const json = (response.headers.get('Content-Type') || '').includes('application/json');
  const parsed = json ? await response.json().catch(() => null) : await response.text();
  if (!response.ok) {
    const data = json ? parsed : null;
    if (method !== 'GET') noteAnswer(response.status, errorText(data));
    throw new LedgerError(response.status, errorText(data) || `Request failed (${response.status})`, data);
  }
  return parsed;
}

const seg = value => encodeURIComponent(value);
const query = params => {
  const search = new URLSearchParams();
  for (const [key, value] of Object.entries(params)) {
    if (value !== undefined && value !== null && value !== '') search.set(key, String(value));
  }
  const text = search.toString();
  return text ? `?${text}` : '';
};

/** Most events one page returns. */
export const PAGE = 200;

// ── Investigations ──────────────────────────────────────────────────────

export const listInvestigations = () => request('/api/cyber/investigations');
export const getInvestigation = id => request(`/api/cyber/investigations/${seg(id)}`);
/** `{ title, target_description?, program? }`; empty optional fields are left out. */
export function createInvestigation({ title, target_description, program }) {
  const body = { title: String(title || '').trim() };
  if (target_description?.trim()) body.target_description = target_description.trim();
  if (program?.trim()) body.program = program.trim();
  return request('/api/cyber/investigations', { method: 'POST', body });
}
export const deleteInvestigation = id => request(`/api/cyber/investigations/${seg(id)}`, { method: 'DELETE', body: {} });

/** Events after `after`; `wait` seconds of long poll when there is nothing new. */
export const listEvents = (id, { after = 0, wait = 0, limit = PAGE } = {}) =>
  request(`/api/cyber/investigations/${seg(id)}/events${query({ after, wait, limit })}`);
/** Change an investigation's title, description or program
 * (`investigation_updated`); only the fields given are sent. */
export function updateInvestigation(id, changes) {
  const data = {};
  for (const key of ['title', 'target_description', 'program']) if (changes[key] !== undefined) data[key] = changes[key];
  return postEvent(id, { kind: 'investigation_updated', data });
}
/** Post a person's event: `{ kind, body?, reply_to?, refs?, data?, idempotency_key? }`. */
export function postEvent(id, event) {
  const body = { kind: event.kind };
  for (const key of ['body', 'reply_to', 'refs', 'data', 'idempotency_key']) {
    if (event[key] !== undefined && event[key] !== null && event[key] !== '') body[key] = event[key];
  }
  return request(`/api/cyber/investigations/${seg(id)}/events`, { method: 'POST', body });
}
export const getProvenance = (id, eventId) => request(`/api/cyber/investigations/${seg(id)}/events/${seg(eventId)}`);
export const getThread = (id, rootId, { after = 0, limit = PAGE } = {}) =>
  request(`/api/cyber/investigations/${seg(id)}/threads/${seg(rootId)}${query({ after, limit })}`);
export const listFindings = id => request(`/api/cyber/investigations/${seg(id)}/findings`);
export const listTargets = id => request(`/api/cyber/investigations/${seg(id)}/targets`);
export const getTarget = (id, targetId) => request(`/api/cyber/investigations/${seg(id)}/targets/${seg(targetId)}`);
/** A tool call's native record: plain text, never rendered. */
export const nativeToolCall = (id, eventId) => request(`/api/cyber/investigations/${seg(id)}/tool-calls/${seg(eventId)}/native`);
/** Attachments as the ledger recorded them (`agent_attached`/`agent_detached`). */
export const ledgerAttachments = id => request(`/api/cyber/investigations/${seg(id)}/attachments`);

/** Bind a Dyson conversation to an investigation (also records `session_linked`). */
export const bindConversation = (chatId, investigation) =>
  request(`/api/cyber/conversations/${seg(chatId)}/investigation`, {
    method: 'POST',
    body: { investigation },
  });

// ── Run requests (proposed by an attached analyst) ──────────────────────

/** `{ requests: [RunRequest] }`. */
export const listRunRequests = id => request(`/api/cyber/investigations/${seg(id)}/run-requests`);
/** Approve: `{ engagement }` with the boundary the operator typed, or `{}`
 * for a harness that needs none. Nothing from the request is copied in. */
export function approveRunRequest(id, eventId, engagement) {
  return request(`/api/cyber/investigations/${seg(id)}/run-requests/${seg(eventId)}/approve`, {
    method: 'POST', body: engagement ? { engagement } : {},
  });
}
export const rejectRunRequest = (id, eventId) =>
  request(`/api/cyber/investigations/${seg(id)}/run-requests/${seg(eventId)}/reject`, { method: 'POST', body: {} });

// ── Search and status ───────────────────────────────────────────────────

/** `GET /api/cyber/ledger/search`: `q` text, or `target` as `type:value`. */
export const searchLedger = params => request(`/api/cyber/ledger/search${query(params)}`);
export const ledgerStatus = () => request('/api/cyber/ledger/status');
export const overrideGate = () => request('/api/cyber/ledger/status', { method: 'POST', body: { override: true } });

// ── Attachments (Swarm's routes, same origin) ───────────────────────────

export const SWARM_ATTACHMENTS = '/_swarm/ledger/v1/attachments';
/** Swarm's default and longest attachment lifetimes. */
export const DEFAULT_TTL = 24 * 60 * 60;
export const MAX_TTL = 7 * 24 * 60 * 60;
export const MAX_LABEL = 120;

/** The caller's attachments on this VM (every investigation); `{ attachments: [...] }`. */
export const swarmAttachments = () => request(SWARM_ATTACHMENTS);
export function createAttachment({ investigation_id, reviewer_instance_id, label = '', evidence = false, ttl_seconds = DEFAULT_TTL }) {
  return request(SWARM_ATTACHMENTS, {
    method: 'POST',
    body: {
      investigation_id,
      reviewer_instance_id: String(reviewer_instance_id || '').trim(),
      label: String(label || '').trim(),
      evidence: Boolean(evidence),
      ttl_seconds: Math.min(MAX_TTL, Math.max(1, Math.round(ttl_seconds))),
    },
  });
}
export const revokeAttachment = id => request(`${SWARM_ATTACHMENTS}/${seg(id)}`, { method: 'DELETE', body: {} });

/** This VM's companion as Swarm reports it (read only):
 * `{ companions: [Companion], manage_url }`. */
export const SWARM_COMPANION = '/_swarm/companion/v1';
export const companionState = () => request(SWARM_COMPANION);

// ── Runs and conversations ──────────────────────────────────────────────

/** Most other investigations a run may also read. */
export const MAX_LEDGER_READ = 15;

/** A `POST /api/cyber/runs` body: `body` for `harness`, filed in
 * `filing.investigation` when one is chosen, with `filing.ledgerRead` as
 * `ledger_read` (only with an investigation; not itself, no repeats, at most
 * 15). Everything comes from the arguments: nothing is remembered between
 * calls, so a run started anywhere files only where its own form said. */
export function runRequest(harness, filing, body) {
  const req = { ...body, harness: harness.id };
  delete req.investigation;
  delete req.ledger_read;
  const investigation = filing?.investigation;
  if (!investigation) return req;
  req.investigation = investigation;
  const reads = [...new Set(filing.ledgerRead || [])].filter(id => id && id !== investigation).slice(0, MAX_LEDGER_READ);
  if (reads.length) req.ledger_read = reads;
  return req;
}

/** A turn/session body helper, filed in `investigation` when given. */
export const sessionRequest = (text, investigation) => (investigation ? { text, investigation } : { text });
