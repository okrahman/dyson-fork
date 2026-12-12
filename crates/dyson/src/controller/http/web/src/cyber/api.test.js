import { afterEach, describe, expect, it, vi } from 'vitest';
import { activeRuns, api, fileUrl, notMine, runStatus, setCyberClient, toolBusy } from './api.js';
import { DysonClient } from '../api/client.js';

afterEach(() => {
  setCyberClient(null);
  vi.restoreAllMocks();
});

describe('cyber api helpers', () => {
  it('toolBusy enforces per-tool concurrency', () => {
    const strix = { id: 'strix', label: 'Strix', max_concurrent: 1 };
    const mantis = { id: 'mantis', label: 'Mantis', max_concurrent: 1 };
    const parallel = { id: 'sourcescan', label: 'Source scan', max_concurrent: 3 };
    const runs = [
      { id: '1', harness: 'strix', status: 'running' },
      { id: '2', harness: 'sourcescan', status: 'running' },
      { id: '3', harness: 'sourcescan', status: 'cancelling' },
      { id: '4', harness: 'mantis', status: 'findings' },
    ];
    expect(activeRuns(runs).map(r => r.id)).toEqual(['1', '2', '3']);
    expect(toolBusy(strix, runs)).toBe('Strix is already running');
    expect(toolBusy(mantis, runs)).toBe('');
    expect(toolBusy(parallel, runs)).toBe('');
    expect(toolBusy(parallel, [...runs, { id: '5', harness: 'sourcescan', status: 'running' }]))
      .toBe('Source scan has 3 runs active');
    expect(toolBusy(null, runs)).toBe('');
  });

  it('runStatus distinguishes finished Report runs', () => {
    expect(runStatus({ harness: 'report', status: 'completed' })).toEqual(['Report written', 'ok']);
    expect(runStatus({ harness: 'strix', status: 'completed' })).toEqual(['No findings', 'ok']);
    expect(runStatus({ harness: 'strix', status: 'findings' })).toEqual(['Findings', 'warn']);
  });

  it('fileUrl targets /api/cyber/runs and encodes segments', () => {
    expect(fileUrl('abc', 'dir/file name.md')).toBe('/api/cyber/runs/abc/file/dir/file%20name.md');
  });

  it('notMine turns 404 into a clear ownership error', () => {
    expect(() => notMine('run')(Object.assign(new Error('not found'), { status: 404 })))
      .toThrow('No such run, or it is not yours.');
    expect(() => notMine('run')(Object.assign(new Error('boom'), { status: 500 })))
      .toThrow('boom');
  });

  it('routes through DysonClient with bearer auth and X-Dyson-CSRF (no X-Glitch)', async () => {
    const seen = [];
    const fetchMock = vi.fn(async (url, init) => {
      seen.push({ url, init, headers: new Headers(init?.headers || {}) });
      return new Response(JSON.stringify({ ok: true }), {
        status: 200,
        headers: { 'Content-Type': 'application/json' },
      });
    });
    const client = new DysonClient({ fetch: fetchMock, getToken: () => 'tok-test' });
    setCyberClient(client);

    const result = await api('/api/cyber/runs', { harness: 'strix', target: './app' });
    expect(result).toEqual({ ok: true });
    expect(seen).toHaveLength(1);
    expect(seen[0].url).toBe('/api/cyber/runs');
    expect(seen[0].init.method).toBe('POST');
    expect(seen[0].headers.get('authorization')).toBe('Bearer tok-test');
    expect(seen[0].headers.get('x-dyson-csrf')).toBe('1');
    expect(seen[0].headers.get('x-glitch')).toBeNull();
  });
});
