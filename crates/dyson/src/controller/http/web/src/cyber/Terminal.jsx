import React from 'react';
import { api } from './api.js';
import { connectTerminal } from './terminalSocket.js';

// ANSI palettes tuned to the dyson-common tokens (dark and light). The
// background and text come from the tokens themselves, so the terminal sits
// in the page rather than on it.
const PALETTES = {
  dark: {
    black: '#1d2230', red: '#f87171', green: '#34d399', yellow: '#fbbf24', blue: '#6ea9ff', magenta: '#c4a1ff', cyan: '#5eead4', white: '#e5e7eb',
    brightBlack: '#5b6478', brightRed: '#fca5a5', brightGreen: '#6ee7b7', brightYellow: '#fcd34d', brightBlue: '#9cc4ff', brightMagenta: '#ddc7ff', brightCyan: '#99f6e4', brightWhite: '#ffffff',
  },
  light: {
    black: '#101a2e', red: '#dc2626', green: '#047857', yellow: '#b45309', blue: '#2563eb', magenta: '#7c3aed', cyan: '#0e7490', white: '#d3ddf0',
    brightBlack: '#5f6b85', brightRed: '#ef4444', brightGreen: '#059669', brightYellow: '#d97706', brightBlue: '#3b82f6', brightMagenta: '#8b5cf6', brightCyan: '#0891b2', brightWhite: '#ffffff',
  },
};

// xterm parses colours itself, so no color-mix(): accent at 32% as rgba.
function translucent(hex, alpha) {
  const m = /^#?([0-9a-f]{2})([0-9a-f]{2})([0-9a-f]{2})$/i.exec(hex);
  return m ? `rgba(${parseInt(m[1], 16)}, ${parseInt(m[2], 16)}, ${parseInt(m[3], 16)}, ${alpha})` : hex;
}

function theme() {
  const css = getComputedStyle(document.documentElement);
  const token = name => css.getPropertyValue(name).trim();
  const mode = css.colorScheme.includes('light') ? 'light' : 'dark';
  return {
    ...PALETTES[mode],
    background: mode === 'dark' ? '#0b0d12' : token('--bg-1'),
    foreground: token('--fg'),
    cursor: token('--accent'),
    cursorAccent: mode === 'dark' ? '#0b0d12' : '#ffffff',
    selectionBackground: translucent(token('--accent'), 0.32),
  };
}

const STATE = {
  connecting: 'Connecting',
  connected: 'Connected',
  reconnecting: 'Reconnecting',
  ended: 'Detached',
};

// One live shell for the VM: the first running terminal, or a new one.
async function terminalId(cols, rows) {
  const live = (await api('/api/cyber/terminals')).find(t => t.alive);
  return live ? live.id : (await api('/api/cyber/terminals', { cols, rows })).id;
}

export function TerminalPage({ onError }) {
  const host = React.useRef(null);
  const [state, setState] = React.useState('connecting');
  const [generation, setGeneration] = React.useState(0);

  React.useEffect(() => {
    let stop = null;
    let cancelled = false;
    setState('connecting');
    // xterm loads with the first terminal opened, not with the app.
    import('./xterm.js').then(xterm => {
      if (!cancelled) stop = attach(xterm);
    }).catch(err => { if (!cancelled) onError(`The terminal failed to load: ${err.message}`); });
    return () => { cancelled = true; if (stop) stop(); };
  }, [generation, onError]);

  function attach({ Terminal: XTerm, FitAddon, WebLinksAddon }) {
    const term = new XTerm({
      allowProposedApi: true,
      cursorBlink: true,
      cursorStyle: 'bar',
      fontFamily: getComputedStyle(document.documentElement).getPropertyValue('--mono').trim() || 'monospace',
      // Narrow screens trade size for columns: herdr needs ~60 to be useful.
      fontSize: matchMedia('(max-width: 600px)').matches ? 12 : 13.5,
      lineHeight: 1.25,
      letterSpacing: 0,
      scrollback: 5000,
      macOptionIsMeta: true,
      theme: theme(),
    });
    const fit = new FitAddon();
    term.loadAddon(fit);
    term.loadAddon(new WebLinksAddon((_, uri) => window.open(uri, '_blank', 'noopener')));
    term.open(host.current);
    fit.fit();
    term.focus();

    const encoder = new TextEncoder();
    const scheme = location.protocol === 'https:' ? 'wss' : 'ws';
    const session = connectTerminal({
      resolveId: () => terminalId(term.cols, term.rows),
      open: id => {
        const ws = new WebSocket(`${scheme}://${location.host}/api/cyber/terminals/${encodeURIComponent(id)}/socket`);
        ws.binaryType = 'arraybuffer';
        return ws;
      },
      stillAlive: id => api('/api/cyber/terminals').then(list => list.some(t => t.id === id && t.alive)),
      setState,
      onError,
      // The server replays its scrollback; start from a clean screen.
      onOpen: () => { term.reset(); sendSize(); },
      onMessage: event => term.write(new Uint8Array(event.data)),
    });
    const send = data => session.send(data);
    const sendSize = () => send(JSON.stringify({ type: 'resize', cols: term.cols, rows: term.rows }));

    const input = term.onData(data => send(encoder.encode(data)));
    const binary = term.onBinary(data => send(Uint8Array.from(data, c => c.charCodeAt(0))));
    const resized = term.onResize(sendSize);
    const observer = new ResizeObserver(() => { try { fit.fit(); } catch { /* hidden */ } });
    observer.observe(host.current);
    const colorScheme = matchMedia('(prefers-color-scheme: light)');
    const retheme = () => { term.options.theme = theme(); };
    colorScheme.addEventListener('change', retheme);
    const themed = new MutationObserver(retheme);
    themed.observe(document.documentElement, { attributes: true, attributeFilter: ['data-theme'] });

    return () => {
      session.stop();
      input.dispose(); binary.dispose(); resized.dispose();
      observer.disconnect(); themed.disconnect();
      colorScheme.removeEventListener('change', retheme);
      term.dispose();
    };
  }

  return (
    <section className="glitch-terminal" aria-label="Terminal">
      <div className="glitch-terminal-bar">
        <span className={`glitch-terminal-state is-${state}`} role="status"><i aria-hidden="true"/>{STATE[state]}</span>
        <a href="https://github.com/ogulcancelik/herdr" target="_blank" rel="noreferrer">herdr</a>
        <span className="glitch-terminal-keys"><kbd>ctrl b</kbd> commands</span>
      </div>
      <div className="glitch-terminal-screen" ref={host}/>
      {state === 'ended' ? (
        <div className="glitch-terminal-ended">
          <p><strong>Detached from herdr.</strong> Its workspaces and agents are still running.</p>
          <button type="button" className="btn btn-primary" autoFocus onClick={() => setGeneration(g => g + 1)}>Reattach</button>
        </div>
      ) : null}
    </section>
  );
}
