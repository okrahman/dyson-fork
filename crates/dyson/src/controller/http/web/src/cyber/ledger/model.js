// What the Board pages show, as pure functions (model.test.js): who wrote
// an entry and how far to trust it, one line per event kind, search results
// in their four groups, and what an error means to the operator.
import { isReadOnly, readOnlyReason } from './gate.js';

// Ledger text is data, often written by a model or copied from a target.
// It is only ever rendered as plain text (`plain`); nothing here builds
// markup or links from it.

/** Any ledger value as plain text: strings as they are, other values as JSON. */
export function plain(value) {
  if (value === null || value === undefined) return '';
  if (typeof value === 'string') return value;
  if (typeof value === 'number' || typeof value === 'boolean') return String(value);
  try { return JSON.stringify(value); } catch { return String(value); }
}

const short = id => plain(id).slice(0, 8);

// ── URLs ────────────────────────────────────────────────────────────────

export const INVESTIGATION_TABS = ['timeline', 'findings', 'targets', 'requests', 'status'];

/** The Board: the list of the operator's investigations. */
export const BOARD_URL = '#/cyber/board';

/** `#/cyber/board/<id>[/<tab>[/<item>]]`; `item` (an event, finding or
 * target ID, which hold colons) is encoded. */
export const investigationUrl = (id, tab, item) =>
  `${BOARD_URL}/${id}${tab ? `/${tab}` : ''}${item ? `/${encodeURIComponent(item)}` : ''}`;
export const targetUrl = (investigation, targetId) => investigationUrl(investigation, 'targets', targetId);
/** `#/cyber/board/search?q=` or `?target=type:value`. */
export function searchUrl({ q, target } = {}) {
  const params = new URLSearchParams();
  if (target) params.set('target', target);
  else if (q) params.set('q', q);
  return `${BOARD_URL}/search?${params}`;
}

const TARGET_TYPES = new Set(['site', 'domain', 'repository', 'product']);

/** What the search box asks: `type:value` with a known type searches that
 * target, anything else is text (`{ q }`). */
export function parseSearch(text) {
  const value = String(text || '').trim();
  const colon = value.indexOf(':');
  if (colon > 0 && TARGET_TYPES.has(value.slice(0, colon).toLowerCase()) && value.slice(colon + 1).trim()) {
    return { target: `${value.slice(0, colon).toLowerCase()}:${value.slice(colon + 1).trim()}` };
  }
  return { q: value };
}

/** A target key as search takes it: `type:value`. */
export const targetKey = key => `${key?.type}:${key?.value}`;

// ── Actors and taint ────────────────────────────────────────────────────

export function actorOf(actor, attachments = []) {
  const kind = actor?.kind;
  if (kind === 'operator') return { kind: 'person', label: 'Person', detail: plain(actor.user_id) };
  if (kind === 'glitch') return { kind: 'model', label: 'Agent', detail: actor.session_id ? `session ${short(actor.session_id)}` : '' };
  if (kind === 'attached') {
    const attachment = attachments.find(a => (a.attachment_id || a.id) === actor.attachment_id);
    return {
      kind: 'reviewer', label: attachment?.role === 'analyst' ? 'Attached analyst' : 'Attached reviewer',
      detail: attachment?.label ? plain(attachment.label) : `attachment ${short(actor.attachment_id)}`,
      declared: Boolean(attachment?.label),
      by: plain(actor.user_id),
    };
  }
  if (kind === 'importer') return { kind: 'importer', label: 'Importer', detail: plain(actor.source) };
  if (kind === 'server') return { kind: 'server', label: 'Server', detail: '' };
  if (!kind) return { kind: 'server', label: 'Unknown', detail: '' };
  return { kind: 'tool', label: `Tool · ${plain(kind)}`, detail: actor.run_id ? `run ${short(actor.run_id)}` : '' };
}

/** How far to trust an entry, from its `taint`. */
export const TAINT = {
  operator: { kind: 'person', label: 'Person\'s statement' },
  agent: { kind: 'model', label: 'Model proposal' },
  tool: { kind: 'tool', label: 'Tool output' },
  system: { kind: 'server', label: 'System record' },
};
export const taintOf = taint => TAINT[taint] || { kind: 'server', label: `Taint: ${plain(taint) || 'unknown'}` };

/** A proposer as LinkRow and open proposals name it (an actor kind). */
export function proposerLabel(kind) {
  if (kind === 'operator') return 'a person';
  if (kind === 'glitch') return 'the agent';
  if (kind === 'attached') return 'an attached reviewer';
  if (kind === 'importer') return 'the importer';
  if (kind === 'server') return 'the server';
  return kind ? `tool ${plain(kind)}` : 'unknown';
}

// ── Events ──────────────────────────────────────────────────────────────

export const FINDING_STATUS = {
  candidate: ['Candidate', 'neutral'],
  reproduced: ['Reproduced', 'danger'],
  not_reproduced: ['Not reproduced', 'ok'],
  rejected: ['Rejected', 'neutral'],
  duplicate: ['Duplicate', 'neutral'],
  ready_for_review: ['Ready for review', 'warn'],
};
export const findingStatus = status => FINDING_STATUS[status] || [plain(status) || 'Unknown', 'neutral'];

export const VERDICT = {
  agree: 'Agrees',
  disagree: 'Disagrees',
  needs_evidence: 'Needs evidence',
  duplicate_suspected: 'Suspects a duplicate',
  severity: 'Suggests a severity',
};

export const RELATION = {
  uses_product: 'uses product',
  source_repository: 'source repository',
  same_site: 'same site as',
  related_to: 'related to',
};

/** Kinds a person writes from the composer. */
export const POST_KINDS = [['note', 'Note'], ['question', 'Question'], ['hypothesis', 'Hypothesis'], ['observation', 'Observation']];

/** A task's outcome: `[label, StatusBadge tone]`. */
export const TASK_OUTCOME = { done: ['Done', 'ok'], failed: ['Failed', 'danger'] };
export const taskOutcome = outcome => TASK_OUTCOME[outcome] || [plain(outcome) || 'Finished', 'neutral'];

/** A task's labels (`{key: value}`) as `key=value, ...`, or ''. */
export function taskLabels(labels) {
  if (!labels || typeof labels !== 'object' || Array.isArray(labels)) return '';
  return Object.entries(labels).map(([key, value]) => `${plain(key)}=${plain(value)}`).join(', ');
}

/** A date-time as the pages show it, or the raw text when it is not one. */
export function when(at) {
  const date = new Date(at);
  return at === undefined || at === null || Number.isNaN(date.getTime())
    ? plain(at) : date.toLocaleString([], { dateStyle: 'medium', timeStyle: 'short' });
}

const KIND_LABEL = {
  note: 'Note', reply: 'Reply', question: 'Question', hypothesis: 'Hypothesis', observation: 'Observation',
  review: 'Review', finding_created: 'Finding', finding_evidence: 'Evidence', finding_status_proposed: 'Status proposed',
  finding_status: 'Status set', run_linked: 'Run linked', session_linked: 'Session linked', scan_linked: 'Scan linked',
  target_created: 'Target', target_alias: 'Alias', target_relation: 'Relation', tool_call: 'Tool call',
  agent_attached: 'Reviewer attached', agent_detached: 'Reviewer detached', read_granted: 'Read granted',
  capture_gap: 'Capture gap', recovery: 'Recovery', investigation_updated: 'Investigation updated',
  run_request: 'Run request', run_request_decided: 'Run request decided',
  task_created: 'Task', task_claimed: 'Task claimed', task_released: 'Task released', task_completed: 'Task finished',
};
export const kindLabel = kind => KIND_LABEL[kind] || plain(kind);

/** `type:value` of target `id`, from `targets` (a Map or list), else a short ID. */
function targetName(targets, id) {
  const list = targets instanceof Map ? null : targets;
  const target = targets instanceof Map ? targets.get(id) : (list || []).find(t => t.id === id);
  return target ? `${target.type}:${target.value}` : `target ${plain(id).split(':').pop()}`;
}

/** One plain-text line for what an event records, beside its body. */
export function eventSummary(event, context = {}) {
  const data = event?.data || {};
  const finding = id => {
    const found = (context.findings || []).find(f => f.id === id);
    return found ? `"${plain(found.title)}"` : `finding #${plain(id).split(':').pop()}`;
  };
  const task = id => {
    const found = (context.tasks || []).find(t => t.id === id);
    return found?.data?.title ? `task "${plain(found.data.title)}"` : `task #${plain(id).split(':').pop()}`;
  };
  switch (event?.kind) {
    case 'question': return data.to ? `Question for ${plain(data.to)}` : '';
    case 'review': return `${VERDICT[data.verdict] || plain(data.verdict)}${data.severity ? ` (${plain(data.severity)})` : ''} on ${finding(data.finding)}`;
    case 'finding_created': return `${plain(data.title)} · ${plain(data.native_id)} from run ${short(data.run_id)}`;
    case 'finding_evidence': return `Evidence for ${finding(data.finding)}`;
    case 'finding_status_proposed': return `Proposes ${findingStatus(data.status)[0].toLowerCase()} for ${finding(data.finding)}`;
    case 'finding_status': return `Set ${finding(data.finding)} to ${findingStatus(data.status)[0].toLowerCase()}`;
    case 'run_linked': return `Linked run ${short(data.run_id)}`;
    case 'session_linked': return `Linked session ${short(data.session_id)}`;
    case 'scan_linked': return `Linked scan ${plain(data.scan_id)} of run ${short(data.run_id)}`;
    case 'target_created': return `${plain(data.type)}:${plain(data.value)}${data.display && data.display !== data.value ? ` (${plain(data.display)})` : ''}`;
    case 'target_alias': return `${plain(data.alias)} as an alias of ${targetName(context.targets, data.target)} · ${plain(data.state)}`;
    case 'target_relation':
      return `${targetName(context.targets, data.from)} ${RELATION[data.relation] || plain(data.relation)} ${targetName(context.targets, data.to)}${data.version ? ` ${plain(data.version)}` : ''} · ${plain(data.state)}`;
    case 'tool_call': return `${plain(data.source)} · ${plain(data.tool)} · ${plain(data.status)}${data.content_state === 'withheld' ? ' · content withheld' : ''}`;
    case 'agent_attached': return `${plain(data.label) || 'A reviewer'} (declared) as ${plain(data.role)}${data.evidence ? ', with report excerpts' : ''}, until ${plain(data.expires_at)}`;
    case 'agent_detached': return `Attachment ${short(data.attachment_id)} detached`;
    case 'read_granted': return `Run ${short(data.run_id)} may read ${(data.investigations || []).length} more investigation(s)`;
    case 'capture_gap': return `${data.source ? `${plain(data.source)}: ` : ''}${plain(data.reason)}`;
    case 'recovery': return 'The board recovered after a restart or restore';
    case 'run_request': return `Proposes a ${plain(data.harness) || 'tool'} run${data.mode ? ` (${plain(data.mode)})` : ''} on ${plain(data.target)}`;
    case 'run_request_decided': return runRequestDecision(data);
    case 'task_created': {
      const labels = taskLabels(data.labels);
      const after = Array.isArray(data.depends_on) && data.depends_on.length
        ? `after ${data.depends_on.map(task).join(', ')}` : '';
      return [plain(data.title), labels, after].filter(Boolean).join(' · ');
    }
    case 'task_claimed':
      return `${data.renewal ? 'Renewed' : 'Claimed'} ${task(data.task)}${data.lease_until ? ` until ${when(data.lease_until)}` : ''}`;
    case 'task_released': return `Released ${task(data.task)}; it is ready again`;
    case 'task_completed': return `${taskOutcome(data.outcome)[0]}: ${task(data.task)}`;
    case 'investigation_updated': return ['title', 'target_description', 'program'].filter(k => data[k] !== undefined).map(k => `${k.replace('_', ' ')}: ${plain(data[k])}`).join(' · ');
    default: return '';
  }
}

function runRequestDecision(data) {
  const request = `request #${plain(data.request).split(':').pop()}`;
  if (data.decision === 'approved') return `Approved ${request}${data.run_id ? `, run ${short(data.run_id)}` : ''}`;
  if (data.decision === 'rejected') return `Rejected ${request}`;
  return `Decided ${request}`;
}

/** The thread an event belongs to (its own ID when it starts one). */
export const threadOf = event => event?.thread_id || event?.id;

/** Merge a page of events into `known` (by `seq`), in order. */
export function mergeEvents(known, page) {
  const bySeq = new Map((known || []).map(e => [e.seq, e]));
  for (const event of page || []) bySeq.set(event.seq, event);
  return [...bySeq.values()].sort((a, b) => a.seq - b.seq);
}

/** Capture coverage from the loaded events: tool calls by source, withheld
 * ones, and every `capture_gap`. */
export function captureCoverage(events) {
  const sources = new Map();
  const gaps = [];
  for (const event of events || []) {
    if (event.kind === 'tool_call') {
      const source = plain(event.data?.source) || 'unknown';
      const row = sources.get(source) || { source, calls: 0, withheld: 0 };
      row.calls += 1;
      if (event.data?.content_state === 'withheld') row.withheld += 1;
      sources.set(source, row);
    } else if (event.kind === 'capture_gap') {
      gaps.push(event);
    }
  }
  return { sources: [...sources.values()].sort((a, b) => a.source.localeCompare(b.source)), gaps };
}

// ── Attachments ─────────────────────────────────────────────────────────

export function attachmentState(row) {
  if (row?.state === 'live' || row?.state === 'expired' || row?.state === 'detached') return row.state;
  if (row?.revoked_at || row?.detached_at) return 'detached';
  return row?.live ? 'live' : 'expired';
}
export const ATTACHMENT_STATE = { live: ['Live', 'ok'], expired: ['Expired', 'neutral'], detached: ['Revoked', 'neutral'] };

// ── Run requests ────────────────────────────────────────────────────────

export const RUN_REQUEST_STATE = {
  pending: ['Waiting for you', 'warn'],
  approved: ['Approved', 'ok'],
  rejected: ['Rejected', 'neutral'],
  stale: ['Stale', 'neutral'],
};
export const STALE_REASON = {
  detached: 'The agent that asked for it has been detached.',
  expired: 'The attachment of the agent that asked for it has expired.',
  older_epoch: 'It was made before the board was restored, so it belongs to an older history.',
};
export const staleReason = reason => STALE_REASON[reason] || (reason ? `It is stale (${plain(reason)}).` : 'It is stale.');

export function requestInvestigation(eventId) {
  const parts = plain(eventId).split(':');
  return parts.length >= 4 && /^[0-9a-f]{32}$/.test(parts[parts.length - 3]) ? parts[parts.length - 3] : '';
}

export const runRequestState = state => RUN_REQUEST_STATE[state] || [plain(state) || 'Unknown', 'neutral'];

export function sortRunRequests(requests) {
  const list = Array.isArray(requests) ? [...requests] : [];
  return list.sort((a, b) => (a.state === 'pending' ? 0 : 1) - (b.state === 'pending' ? 0 : 1)
    || String(b.at || '').localeCompare(String(a.at || '')));
}

export function typedHost(text) {
  const value = String(text || '').trim().replace(/\.$/, '');
  if (!value || /[\s/:@?#\\]/.test(value)) return '';
  try {
    const host = new URL(`https://${value}/`).hostname;
    return /^[a-z0-9.-]+$/.test(host) && !host.startsWith('.') && !host.includes('..') ? host : '';
  } catch { return ''; }
}

// ── Capture ─────────────────────────────────────────────────────────────

export function captureRows(status, investigation) {
  return (status?.capture || [])
    .filter(c => c.investigation === investigation)
    .map(c => {
      const position = c.position || {};
      const where = position.seq !== undefined && position.seq !== null ? `event #${plain(position.seq)}`
        : position.native !== undefined ? `native ${plain(position.native)}` : 'not started';
      return {
        key: plain(c.key), source: plain(c.source), runId: c.run_id || null, sessionId: c.session_id || null,
        scanId: c.scan_id || null, where, openCalls: Number(position.open_calls) || 0, readAt: c.read_at || null,
      };
    })
    .sort((a, b) => a.source.localeCompare(b.source) || a.key.localeCompare(b.key));
}

// ── Mirror and gate ─────────────────────────────────────────────────────

export function mirrorLine(mirror) {
  if (!mirror || mirror.mirrored_through_seq === null || mirror.mirrored_through_seq === undefined) {
    return { known: false, text: 'Mirror status unknown' };
  }
  const behind = Math.max(0, (mirror.last_seq || 0) - mirror.mirrored_through_seq);
  return {
    known: true,
    text: `Mirrored through #${mirror.mirrored_through_seq} of #${mirror.last_seq}`,
    behind,
  };
}

export function gateLine(status) {
  const gate = status?.gate;
  if (!gate) return { writable: false, text: 'Gate state unknown' };
  if (gate.state === 'writable') return { writable: true, text: `Writable · epoch ${gate.epoch}` };
  return { writable: false, text: `Read-only: ${plain(gate.reason) || 'no reason given'}` };
}

// ── Search ──────────────────────────────────────────────────────────────

export const GROUPS = [
  { id: 'direct', label: 'Direct', note: 'Work tagged with this target' },
  { id: 'related', label: 'Related', note: 'Work on a target reachable over confirmed relations' },
  { id: 'proposed', label: 'Proposed links', note: 'Unconfirmed relations and aliases; not expanded' },
  { id: 'text', label: 'Text mentions', note: 'Unlinked: the words appear, which is not work on the target' },
];

export function versionNote(hit) {
  if (!hit?.version_matched) return 'version not matched';
  const version = hit.hit_version || hit.path_version;
  return version ? `version ${plain(version)}` : 'version matched';
}

export const pathSteps = hit => (hit?.path || []).map(step => ({
  from: targetKey(step.from),
  relation: RELATION[step.relation] || plain(step.relation),
  to: targetKey(step.to),
  confirmedBy: plain(step.confirmed_by),
  investigation: plain(step.investigation),
  version: step.version ? plain(step.version) : '',
}));

export const cursorOf = next => (next ? `${next.investigation}:${next.epoch}:${next.seq}` : '');

export const SEARCH_FILTERS = ['kind', 'actor', 'status', 'run', 'since', 'until', 'order'];

export function searchParamsFrom(query) {
  const get = key => (query.get(key) || '').trim();
  const params = get('target') ? { target: get('target') } : { q: get('q') };
  for (const key of SEARCH_FILTERS) if (get(key)) params[key] = get(key);
  if (params.order && params.order !== 'relevance') delete params.order;
  return params;
}

export function searchUrlFor(params) {
  const query = new URLSearchParams();
  for (const [key, value] of Object.entries(params)) if (value) query.set(key, value);
  return `${BOARD_URL}/search?${query}`;
}

export function searchSections(result) {
  const resolved = (result?.resolved || []).map(entry => ({
    key: targetKey(entry.target),
    target: entry.target,
    targets: entry.targets || [],
    sameDomain: entry.same_domain || [],
    groups: [
      { ...GROUPS[0], hits: entry.direct?.hits || [], next: entry.direct?.next || null },
      { ...GROUPS[1], hits: entry.related?.hits || [], more: entry.related?.more_not_shown || 0 },
      { ...GROUPS[2], hits: entry.proposed || [] },
    ],
  }));
  const text = { ...GROUPS[3], hits: result?.text_mentions?.hits || [], next: result?.text_mentions?.next || null, nextOffset: result?.text_mentions?.next_offset ?? null };
  const found = resolved.some(r => r.groups.some(g => g.hits.length) || r.sameDomain.length) || text.hits.length > 0;
  return { query: plain(result?.query), resolved, text, coverage: result?.coverage || null, empty: !found };
}

// ── Errors ──────────────────────────────────────────────────────────────

export function describeError(err, what = 'item') {
  const status = err?.status;
  const message = plain(err?.message);
  switch (status) {
    case 0: return { tone: 'danger', text: `Dyson could not be reached. ${message}`.trim() };
    case 400: return { tone: 'danger', text: message || 'The request was not valid.' };
    case 403: return { tone: 'danger', text: message || 'That is not allowed here.' };
    case 404: return { tone: 'neutral', text: `No such ${what}, or it is not yours.` };
    case 409: return isReadOnly(409, message)
      ? { tone: 'warn', readOnly: true, text: `The board is read-only: ${readOnlyReason(message)}. Nothing was written.` }
      : { tone: 'warn', text: message || 'That conflicts with what is already recorded.' };
    case 413: return { tone: 'danger', text: `Too large. ${message || ''} A request body is at most 8 KiB, an event 16 KiB, with at most 16 references.`.replace(/\s+/g, ' ').trim() };
    case 422: return { tone: 'danger', text: message || 'Swarm refused that box as a reviewer.' };
    case 429: return { tone: 'warn', text: `The write budget is spent. ${message}`.trim() };
    case 502: return { tone: 'danger', text: message ? `Swarm: ${message}.` : 'Swarm could not reach this VM.' };
    case 503: return { tone: 'warn', text: message || 'The board is not available.' };
    case 507: return { tone: 'danger', text: 'The board is full (32 MiB per investigation, 128 MiB per VM). Nothing new can be stored until space is freed.' };
    default: return { tone: 'danger', text: message || `Request failed (${status}).` };
  }
}

export const isLocalAnswer = err => err?.status === 404;
