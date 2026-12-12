import { describe, expect, it } from 'vitest';
import { connectTerminal } from './terminalSocket.js';

function deferred() {
  let resolve, reject;
  const promise = new Promise((res, rej) => { resolve = res; reject = rej; });
  return { promise, resolve, reject };
}

function harness(over = {}) {
  const sockets = [];
  const timers = [];
  const states = [];
  const errors = [];
  const deps = {
    resolveId: async () => 'term-1',
    open: id => {
      const ws = { id, readyState: 0, sent: [], closed: false, send(d) { this.sent.push(d); }, close() { this.closed = true; } };
      sockets.push(ws);
      return ws;
    },
    stillAlive: async () => true,
    setState: s => states.push(s),
    onError: m => errors.push(m),
    onOpen: () => {},
    onMessage: () => {},
    setTimer: (fn, ms) => { timers.push({ fn, ms }); return timers.length; },
    clearTimer: () => {},
    ...over,
  };
  return { deps, sockets, timers, states, errors };
}

const tick = () => new Promise(resolve => setTimeout(resolve, 0));

describe('connectTerminal', () => {
  it('connects, then reconnects with back-off when only the connection dropped', async () => {
    const h = harness();
    connectTerminal(h.deps);
    await tick();
    expect(h.sockets.length).toBe(1);
    const ws = h.sockets[0];
    ws.readyState = 1;
    ws.onopen();
    expect(h.states).toEqual(['connected']);
    ws.onclose();
    await tick();
    expect(h.states.at(-1)).toBe('reconnecting');
    expect(h.timers.length).toBe(1);
    expect(h.timers[0].ms).toBe(1000);
  });

  it('stopped while the terminal id is being fetched: no socket opens, no state is set', async () => {
    const id = deferred();
    const h = harness({ resolveId: () => id.promise });
    const session = connectTerminal(h.deps);
    session.stop();
    id.resolve('term-1');
    await tick();
    expect(h.sockets.length).toBe(0);
    expect(h.states).toEqual([]);
  });

  it('stopped while a failed id fetch is pending: no retry timer, no error', async () => {
    const id = deferred();
    const h = harness({ resolveId: () => id.promise });
    const session = connectTerminal(h.deps);
    session.stop();
    id.reject(new Error('down'));
    await tick();
    expect(h.timers.length).toBe(0);
    expect(h.errors).toEqual([]);
  });

  it('stopped while checking whether the shell is alive: no reconnect is scheduled', async () => {
    const alive = deferred();
    const h = harness({ stillAlive: () => alive.promise });
    const session = connectTerminal(h.deps);
    await tick();
    const ws = h.sockets[0];
    ws.onclose();
    session.stop();
    alive.resolve(true);
    await tick();
    expect(h.timers.length).toBe(0);
    expect(h.states).not.toContain('reconnecting');
    expect(ws.closed).toBe(true);
  });

  it('an ended shell says so and stops', async () => {
    const h = harness({ stillAlive: async () => false });
    connectTerminal(h.deps);
    await tick();
    h.sockets[0].onclose();
    await tick();
    expect(h.states.at(-1)).toBe('ended');
    expect(h.timers.length).toBe(0);
  });

  it('send only writes to an open socket', async () => {
    const h = harness();
    const session = connectTerminal(h.deps);
    session.send('early');
    await tick();
    const ws = h.sockets[0];
    session.send('still connecting');
    ws.readyState = 1;
    session.send('ls');
    expect(ws.sent).toEqual(['ls']);
  });
});
