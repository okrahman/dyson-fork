import { describe, expect, it } from 'vitest';
import { OUTPUT_TAIL, outputTail, fetchOutput } from './output.js';

const enc = s => new TextEncoder().encode(s);
const chunk = (start, text) => { const bytes = enc(text); return { start, end: start + bytes.length, bytes }; };

describe('run output tail', () => {
  it('appends new bytes and asks from the end next time', () => {
    const tail = outputTail();
    expect(tail.offset).toBeNull();
    expect(tail.apply(chunk(0, 'hello\n'))).toBe('hello\n');
    expect(tail.offset).toBe(6);
    expect(tail.apply(chunk(6, 'world\n'))).toBe('hello\nworld\n');
    expect(tail.apply(chunk(12, ''))).toBe('hello\nworld\n');
    expect(tail.offset).toBe(12);
  });

  it('replaces text when a chunk does not start at the offset', () => {
    const tail = outputTail();
    tail.apply(chunk(0, 'old\n'));
    expect(tail.apply(chunk(500, 'tail\n'))).toBe('tail\n');
    expect(tail.offset).toBe(505);
  });

  it('decodes multi-byte characters split across fetches once whole', () => {
    const tail = outputTail();
    const bytes = enc('é!');
    expect(tail.apply({ start: 0, end: 1, bytes: bytes.slice(0, 1) })).toBe('');
    expect(tail.apply({ start: 1, end: 3, bytes: bytes.slice(1) })).toBe('é!');
  });

  it('strips ANSI escapes even when split across fetches', () => {
    const tail = outputTail();
    expect(tail.apply(chunk(0, 'a\x1b[3'))).toBe('a');
    expect(tail.apply(chunk(4, '1mred\x1b[0m\n'))).toBe('ared\n');
  });

  it('caps kept text at OUTPUT_TAIL (128 KiB)', () => {
    const tail = outputTail();
    tail.apply(chunk(0, 'x'.repeat(OUTPUT_TAIL)));
    const text = tail.apply(chunk(OUTPUT_TAIL, 'end'));
    expect(text.length).toBe(OUTPUT_TAIL);
    expect(text.endsWith('xend')).toBe(true);
  });

  it('fetchOutput asks from /api/cyber/runs/{id}/output with offset and reads headers', async () => {
    const seen = [];
    const fetchFn = async url => {
      seen.push(url);
      return new Response('world\n', { headers: { 'X-Glitch-Output-Start': '6', 'X-Glitch-Output-Offset': '12' } });
    };
    const got = await fetchOutput('abc', 6, fetchFn);
    expect(seen).toEqual(['/api/cyber/runs/abc/output?offset=6']);
    expect(got.start).toBe(6);
    expect(got.end).toBe(12);
    expect(new TextDecoder().decode(got.bytes)).toBe('world\n');
    await fetchOutput('abc', null, fetchFn);
    expect(seen[1]).toBe('/api/cyber/runs/abc/output');
  });

  it('fetchOutput without offset headers replaces from scratch', async () => {
    const fetchFn = async () => new Response('all of it');
    const got = await fetchOutput('abc', 40, fetchFn);
    expect(got.start).toBeNull();
    const tail = outputTail();
    tail.apply(chunk(0, 'x'.repeat(40)));
    expect(tail.apply(got)).toBe('all of it');
    expect(tail.offset).toBeNull();
  });

  it('fetchOutput surfaces a failed request', async () => {
    const fetchFn = async () => new Response(JSON.stringify({ error: 'nope' }), { status: 404, headers: { 'Content-Type': 'application/json' } });
    await expect(fetchOutput('abc', null, fetchFn)).rejects.toMatchObject({ message: 'nope', status: 404 });
  });
});
