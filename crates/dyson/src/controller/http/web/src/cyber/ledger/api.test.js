import { afterEach, describe, expect, it, vi } from 'vitest';
import { setCyberClient } from '../api.js';
import {
  LedgerError, approveRunRequest, bindConversation, companionState, createAttachment, createInvestigation, deleteInvestigation, errorText,
  listEvents, listRunRequests, MAX_LEDGER_READ, nativeToolCall, overrideGate, postEvent, rejectRunRequest, revokeAttachment,
  runRequest, searchLedger, swarmAttachments,
} from './api.js';

function stub(reply) {
  const calls = [];
  vi.stubGlobal('fetch', async (url, init = {}) => {
    const headers = new Headers(init.headers || {});
    calls.push({ url, init, headers, body: init.body === undefined ? undefined : JSON.parse(init.body) });
    const { status = 200, json, text } = reply(url, init) || {};
    const isJson = json !== undefined;
    return {
      ok: status >= 200 && status < 300,
      status,
      headers: { get: () => (isJson ? 'application/json' : 'text/plain; charset=utf-8') },
      json: async () => json,
      text: async () => text ?? '',
    };
  });
  return calls;
}

afterEach(() => {
  setCyberClient(null);
  vi.restoreAllMocks();
});

const INV = '0123456789abcdef0123456789abcdef';
const EVENT = `inst-1:${INV}:1:42`;

describe('ledger API', () => {
  it('uses /api/cyber/investigations and X-Dyson-CSRF (no X-Glitch)', async () => {
    const calls = stub(() => ({ json: { events: [] } }));
    await listEvents(INV, { after: 7, wait: 25 });
    expect(calls[0].url).toBe(`/api/cyber/investigations/${INV}/events?after=7&wait=25&limit=200`);
    expect(calls[0].headers.get('x-glitch')).toBeNull();
    await postEvent(INV, { kind: 'note', body: 'hello', reply_to: '', refs: undefined, idempotency_key: 'k1' });
    expect(calls[1].init.method).toBe('POST');
    expect(calls[1].headers.get('x-dyson-csrf')).toBe('1');
    expect(calls[1].headers.get('content-type')).toBe('application/json');
    expect(calls[1].body).toEqual({ kind: 'note', body: 'hello', idempotency_key: 'k1' });
    await deleteInvestigation(INV);
    expect(calls[2].init.method).toBe('DELETE');
    expect(calls[2].body).toEqual({});
    await overrideGate();
    expect(calls[3].url).toBe('/api/cyber/ledger/status');
    expect(calls[3].body).toEqual({ override: true });
  });

  it('encodes event IDs with colons into one path segment', async () => {
    const calls = stub(() => ({ text: 'source: strix\n' }));
    const text = await nativeToolCall(INV, EVENT);
    expect(text).toBe('source: strix\n');
    expect(calls[0].url).toBe(`/api/cyber/investigations/${INV}/tool-calls/inst-1%3A${INV}%3A1%3A42/native`);
  });

  it('omits empty optional fields when creating an investigation', async () => {
    const calls = stub(() => ({ status: 201, json: { id: INV } }));
    await createInvestigation({ title: '  Shop ', target_description: ' ', program: 'H1 ' });
    expect(calls[0].url).toBe('/api/cyber/investigations');
    expect(calls[0].body).toEqual({ title: 'Shop', program: 'H1' });
  });

  it('binds a Dyson conversation to an investigation', async () => {
    const calls = stub(() => ({ status: 200, json: { investigation: INV } }));
    await bindConversation('c-0001', INV);
    expect(calls[0].url).toBe('/api/cyber/conversations/c-0001/investigation');
    expect(calls[0].init.method).toBe('POST');
    expect(calls[0].body).toEqual({ investigation: INV });
  });

  it('sends only provided search parameters', async () => {
    const calls = stub(() => ({ json: { resolved: [] } }));
    await searchLedger({ q: 'wordpress', target: '', group: undefined });
    expect(calls[0].url).toBe('/api/cyber/ledger/search?q=wordpress');
    await searchLedger({ target: 'site:shop.example.com' });
    expect(calls[1].url).toBe('/api/cyber/ledger/search?target=site%3Ashop.example.com');
  });

  it('keeps Swarm-served /_swarm/ledger/v1/attachments paths and 7-day TTL cap', async () => {
    const calls = stub(() => ({ status: 201, json: { attachment: {}, mcp_synced: true } }));
    await createAttachment({ investigation_id: INV, reviewer_instance_id: ' box-1 ', label: ' Mythos ', ttl_seconds: 30 * 86400 });
    expect(calls[0].url).toBe('/_swarm/ledger/v1/attachments');
    expect(calls[0].init.method).toBe('POST');
    expect(calls[0].body).toEqual({ investigation_id: INV, reviewer_instance_id: 'box-1', label: 'Mythos', evidence: false, ttl_seconds: 604800 });
    await createAttachment({ investigation_id: INV, reviewer_instance_id: 'b' });
    expect(calls[1].body.ttl_seconds).toBe(86400);
    await swarmAttachments();
    expect(calls[2].url).toBe('/_swarm/ledger/v1/attachments');
    await revokeAttachment('abc');
    expect(calls[3].url).toBe('/_swarm/ledger/v1/attachments/abc');
    expect(calls[3].init.method).toBe('DELETE');
  });

  it('preserves status and message for both error shapes', async () => {
    stub(() => ({ status: 409, json: { error: 'the board is read-only: waiting for the sidecar' } }));
    await expect(postEvent(INV, { kind: 'note', body: 'x' })).rejects.toSatisfy(
      err => err instanceof LedgerError && err.status === 409 && err.message === 'the board is read-only: waiting for the sidecar',
    );
    stub(() => ({ status: 422, json: { error: { code: 'reviewer_refused', message: 'a Strix or ARTEX VM cannot be a reviewer' } } }));
    await expect(createAttachment({ investigation_id: INV, reviewer_instance_id: 'x' })).rejects.toSatisfy(
      err => err.status === 422 && err.message === 'a Strix or ARTEX VM cannot be a reviewer',
    );
    stub(() => ({ status: 404, json: { error: 'source not on this VM', mirror_path: 'chats/strix/x/' } }));
    await expect(nativeToolCall(INV, EVENT)).rejects.toSatisfy(
      err => err.status === 404 && err.body.mirror_path === 'chats/strix/x/',
    );
    vi.stubGlobal('fetch', async () => { throw new TypeError('network down'); });
    await expect(listEvents(INV)).rejects.toSatisfy(err => err.status === 0);
    expect(errorText(null)).toBe('');
  });

  it('files runs only when an investigation is explicitly chosen', () => {
    const strix = { id: 'strix' };
    expect(runRequest(strix, null, { target: 't' })).toEqual({ target: 't', harness: 'strix' });
    expect(runRequest(strix, { investigation: '', ledgerRead: ['x'] }, { target: 't' })).toEqual({ target: 't', harness: 'strix' });
    expect(runRequest(strix, { investigation: INV }, { target: 't' })).toEqual({ target: 't', harness: 'strix', investigation: INV });
    expect(runRequest(strix, undefined, { target: 't', investigation: INV, ledger_read: ['a'] })).toEqual({ target: 't', harness: 'strix' });
  });

  it('deduplicates and caps ledger_read', () => {
    const others = Array.from({ length: MAX_LEDGER_READ + 5 }, (_, i) => `r${i}`);
    const req = runRequest({ id: 'strix' }, { investigation: INV, ledgerRead: [INV, '', 'r0', 'r0', ...others] }, {});
    expect(req.ledger_read.length).toBe(MAX_LEDGER_READ);
    expect(new Set(req.ledger_read).size).toBe(MAX_LEDGER_READ);
    expect(req.ledger_read).not.toContain(INV);
    expect(runRequest({ id: 'strix' }, { investigation: INV, ledgerRead: [INV] }, {}).ledger_read).toBeUndefined();
  });

  it('handles run request endpoints and companion state route', async () => {
    const calls = stub(() => ({ json: { requests: [] } }));
    await listRunRequests(INV);
    expect(calls[0].url).toBe(`/api/cyber/investigations/${INV}/run-requests`);
    const engagement = { in_scope_host: 'shop.example.com', authorization: 'a' };
    await approveRunRequest(INV, EVENT, engagement);
    expect(calls[1].url).toBe(`/api/cyber/investigations/${INV}/run-requests/inst-1%3A${INV}%3A1%3A42/approve`);
    expect(calls[1].body).toEqual({ engagement });
    await approveRunRequest(INV, EVENT, null);
    expect(calls[2].body).toEqual({});
    await rejectRunRequest(INV, EVENT);
    expect(calls[3].url).toBe(`/api/cyber/investigations/${INV}/run-requests/inst-1%3A${INV}%3A1%3A42/reject`);
    expect(calls[3].body).toEqual({});
    await companionState();
    expect(calls[4].url).toBe('/_swarm/companion/v1');
  });
});
