// A run's output, fetched incrementally: the first fetch gets the latest
// OUTPUT_TAIL bytes, every later one only the bytes after the offset the
// server last reported (`/api/cyber/runs/<id>/output?offset=N`).
import { cyberFetch } from '../api.js';

/** What the server keeps, and so what the view keeps: dyson-cyber runs.rs. */
export const OUTPUT_TAIL = 128 * 1024;

const ANSI = /\x1b\[[0-?]*[ -/]*[@-~]/g;
// An escape cut off at the end of what has arrived so far.
const PARTIAL_ANSI = /\x1b(\[[0-?]*[ -/]*)?$/;

/** The text so far and the offset to ask from next. `apply` takes a chunk
 * (`{start, end, bytes}`) and returns the text to show, ANSI stripped. A
 * chunk that does not start at the offset (the reader fell behind the tail,
 * or the server did not say) replaces what was kept. */
export function outputTail() {
  let decoder = new TextDecoder();
  let raw = '';
  const tail = {
    offset: null,
    apply({ start, end, bytes }) {
      if (start === null || start !== tail.offset) {
        decoder = new TextDecoder();
        raw = '';
      }
      raw += decoder.decode(bytes, { stream: true });
      if (raw.length > OUTPUT_TAIL) raw = raw.slice(raw.length - OUTPUT_TAIL);
      tail.offset = start === null ? null : end;
      return raw.replace(ANSI, '').replace(PARTIAL_ANSI, '');
    },
  };
  return tail;
}

const header = (response, name) => {
  const value = response.headers.get(name);
  return value === null || value === '' || !/^\d+$/.test(value) ? null : Number(value);
};

/** Fetch a run's output from `offset` (null: the latest tail). */
export async function fetchOutput(id, offset, fetchImpl = cyberFetch) {
  const response = await fetchImpl(`/api/cyber/runs/${id}/output${offset === null ? '' : `?offset=${offset}`}`);
  if (!response.ok) {
    const json = (response.headers.get('Content-Type') || '').includes('application/json');
    const message = (json && (await response.json().catch(() => null))?.error) || `Request failed (${response.status})`;
    throw Object.assign(new Error(message), { status: response.status });
  }
  const bytes = new Uint8Array(await response.arrayBuffer());
  const start = header(response, 'X-Glitch-Output-Start');
  const end = header(response, 'X-Glitch-Output-Offset');
  return start === null || end === null ? { start: null, end: null, bytes } : { start, end, bytes };
}
