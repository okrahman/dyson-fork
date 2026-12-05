import { describe, expect, it } from 'vitest';
import { whenVisible } from './visible.js';

function fakeDocument(hidden) {
  const listeners = new Set();
  return {
    hidden,
    addEventListener(type, fn) { if (type === 'visibilitychange') listeners.add(fn); },
    removeEventListener(type, fn) { if (type === 'visibilitychange') listeners.delete(fn); },
    show() { this.hidden = false; for (const fn of [...listeners]) fn(); },
    listeners,
  };
}

describe('whenVisible', () => {
  it('resolves at once in a visible tab', async () => {
    expect(await whenVisible(undefined, fakeDocument(false))).toBe(true);
  });

  it('waits for a hidden tab to be shown, then lets go of its listener', async () => {
    const doc = fakeDocument(true);
    const waiting = whenVisible(undefined, doc);
    expect(doc.listeners.size).toBe(1);
    doc.show();
    expect(await waiting).toBe(true);
    expect(doc.listeners.size).toBe(0);
  });

  it('an abort while hidden settles it (false) and removes the listener', async () => {
    const doc = fakeDocument(true);
    const controller = new AbortController();
    const waiting = whenVisible(controller.signal, doc);
    controller.abort();
    expect(await waiting).toBe(false);
    expect(doc.listeners.size).toBe(0);
  });

  it('an already-aborted signal settles at once without listening', async () => {
    const doc = fakeDocument(true);
    const controller = new AbortController();
    controller.abort();
    expect(await whenVisible(controller.signal, doc)).toBe(false);
    expect(doc.listeners.size).toBe(0);
  });
});
