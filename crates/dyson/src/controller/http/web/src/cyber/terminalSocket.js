// The terminal page's connection loop, apart from xterm and the DOM so it can
// be tested: find (or start) the VM's shell, open its socket, and reconnect
// with back-off when only the connection dropped.

const OPEN = 1;

/** Connect to the VM's terminal. Dependencies:
 * - `resolveId()` -> the terminal id (async);
 * - `open(id)` -> a WebSocket-like object (`readyState`, `send`, `close`,
 *   and the `onopen`/`onmessage`/`onclose` handlers this sets);
 * - `stillAlive(id)` -> whether the shell is still running (async);
 * - `setState(state)`, `onError(message)`, `onOpen(socket)`, `onMessage(event)`;
 * - `setTimer(fn, ms)` / `clearTimer(handle)`.
 * Returns `{ send(data), stop() }`. After `stop()` nothing more happens: every
 * step after an `await` checks it, so an unmounted page never opens a socket,
 * sets state or leaves a reconnect timer behind. */
export function connectTerminal({
  resolveId, open, stillAlive, setState, onError, onOpen, onMessage,
  setTimer = setTimeout, clearTimer = clearTimeout,
}) {
  let socket = null, id = null, stopped = false, retry = 0, timer = null;

  const later = (fn, ms) => { if (!stopped) timer = setTimer(fn, ms); };

  async function connect() {
    timer = null;
    if (stopped) return;
    try {
      id = id || await resolveId();
    } catch (err) {
      if (stopped) return;
      onError(err.message);
      setState('reconnecting');
      later(connect, 3000);
      return;
    }
    if (stopped) return;
    const ws = open(id);
    socket = ws;
    ws.onopen = () => {
      if (stopped || socket !== ws) return;
      retry = 0;
      setState('connected');
      onOpen(ws);
    };
    ws.onmessage = event => { if (!stopped && socket === ws) onMessage(event); };
    ws.onclose = async () => {
      if (stopped || socket !== ws) return;
      // Ended, or only the connection dropped?
      const alive = await stillAlive(id).catch(() => true);
      if (stopped || socket !== ws) return;
      if (!alive) { setState('ended'); return; }
      setState('reconnecting');
      later(connect, Math.min(1000 * 2 ** retry++, 10000));
    };
  }

  connect();
  return {
    send(data) { if (!stopped && socket?.readyState === OPEN) socket.send(data); },
    stop() {
      stopped = true;
      if (timer) clearTimer(timer);
      timer = null;
      socket?.close();
    },
  };
}
