import React from 'react';
import { EmptyState, useEscapeKey } from 'dyson-common-ui';
import { useApi } from '../hooks/useApi.js';
import { useAppState } from '../hooks/useAppState.js';
import { activeRuns, api, setCyberClient, toolBusy } from './api.js';
import { TOOL_UIS, toolUi } from './tools/registry.js';
import { RunPage, ToolUis, runUrl } from './runs/RunViews.jsx';
import { RunsPage } from './Runs.jsx';
import { TerminalPage } from './Terminal.jsx';
import { InvestigationsPage } from './ledger/Investigations.jsx';
import { InvestigationPage } from './ledger/Investigation.jsx';
import { SearchPage } from './ledger/Search.jsx';
import { BOARD_URL, INVESTIGATION_TABS } from './ledger/model.js';
import { CompanionPage } from './companion/CompanionPage.jsx';
import './styles/cyber.css';

const ICONS = {
  tool: <><path d="M8 1.75 2.75 3.75v4c0 3.1 2.2 5.4 5.25 6.5 3.05-1.1 5.25-3.4 5.25-6.5v-4z"/><path d="M5.5 8.25h1.4l.9-2 1.4 3.6.9-1.6h1.4"/></>,
  runs: <><path d="M2.75 4h10.5M2.75 8h10.5M2.75 12h6.5"/></>,
  ledger: <><path d="M4 1.75h6.25L12.5 4v10.25H4z"/><path d="M6.25 6.5h4M6.25 9h4M6.25 11.5h2.5"/></>,
  terminal: <><rect x="1.75" y="2.75" width="12.5" height="10.5" rx="1.5"/><path d="m4.5 6.25 2 1.75-2 1.75M8.25 10.25h3.25"/></>,
  companion: <><rect x="1.75" y="2.75" width="7.5" height="7.5" rx="1.25"/><rect x="6.75" y="5.75" width="7.5" height="7.5" rx="1.25"/></>,
};

function NavIcon({ name }) {
  return (
    <svg viewBox="0 0 16 16" fill="none" stroke="currentColor" strokeWidth="1.35" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
      {ICONS[name]}
    </svg>
  );
}

const RUN_TABS = new Set(['findings', 'report', 'output', 'files']);
const ID = /^[0-9a-f]{32}$/;

/** Parse the tail after `#/cyber/` into a cyber sub-route.
 * Supported:
 *   tools/<id>[?query]
 *   runs
 *   runs/<run id>[/<tab>[/<item>]]
 *   board
 *   board/search[?q=|target=]
 *   board/<id>[/<tab>[/<item>]]
 *   terminal
 *   companion[?investigation=<id>]
 *   "" -> default tool (strix or first configured harness).
 */
export function parseCyberPath(rawPath = '') {
  const cleaned = String(rawPath || '').replace(/^\/+/, '');
  const qIndex = cleaned.indexOf('?');
  const path = qIndex >= 0 ? cleaned.slice(0, qIndex) : cleaned;
  const query = qIndex >= 0 ? cleaned.slice(qIndex + 1) : '';
  const parts = path.split('/').filter(Boolean);
  if (parts[0] === 'terminal') return { page: 'terminal' };
  if (parts[0] === 'companion') return { page: 'companion', query };
  if (parts[0] === 'runs' && ID.test(parts[1] || '')) {
    let item = '';
    try { item = parts.slice(3).map(decodeURIComponent).join('/'); } catch { /* bad link opens the tab */ }
    const tab = RUN_TABS.has(parts[2]) ? parts[2] : '';
    return { page: 'run', run: parts[1], tab, item };
  }
  if (parts[0] === 'runs') return { page: 'runs' };
  if (parts[0] === 'board') {
    if (parts[1] === 'search') return { page: 'search', query };
    if (!ID.test(parts[1] || '')) return { page: 'investigations' };
    let item = '';
    try { item = parts.slice(3).map(decodeURIComponent).join('/'); } catch { /* bad link opens the tab */ }
    const tab = INVESTIGATION_TABS.includes(parts[2]) ? parts[2] : '';
    return { page: 'investigation', investigation: parts[1], tab, item: tab ? item : '' };
  }
  if (parts[0] === 'tools' && parts[1]) return { page: 'tool', id: parts[1], query };
  return { page: 'tool', id: '', query };
}

function runActions(run) {
  const { RunActions } = toolUi({ ui: run.harness });
  return RunActions ? <RunActions run={run}/> : null;
}

function usePolled(path, onError) {
  const [value, setValue] = React.useState(null);
  const refresh = React.useCallback(async () => {
    try { setValue(await api(path)); } catch (err) { onError(err.message); }
  }, [path, onError]);
  React.useEffect(() => {
    refresh();
    const timer = setInterval(() => { if (!document.hidden) refresh(); }, 2500);
    const onVisible = () => { if (!document.hidden) refresh(); };
    document.addEventListener('visibilitychange', onVisible);
    return () => {
      clearInterval(timer);
      document.removeEventListener('visibilitychange', onVisible);
    };
  }, [refresh]);
  return [value, refresh];
}

function Pip({ tone = 'accent', label }) {
  return <i className={`glitch-live tone-${tone}`} role="img" aria-label={label}/>;
}

export function CyberWorkspace({ path = '', showSide = false, onHideSide }) {
  const client = useApi();
  setCyberClient(client);
  useEscapeKey(showSide ? onHideSide : null);

  const conversations = useAppState(s => s.conversations);
  const [harnesses, setHarnesses] = React.useState(null);
  const [error, setError] = React.useState('');
  const mainRef = React.useRef(null);
  const onError = React.useCallback(message => setError(message), []);
  const [runs, refresh] = usePolled('/api/cyber/runs', onError);
  const route = React.useMemo(() => parseCyberPath(path), [path]);
  const running = activeRuns(runs);

  React.useEffect(() => {
    setCyberClient(client);
  }, [client]);

  React.useEffect(() => {
    let alive = true;
    api('/api/cyber/harnesses')
      .then(list => { if (alive) setHarnesses(Array.isArray(list) ? list : []); })
      .catch(err => { if (alive) { setHarnesses([]); onError(err.message); } });
    return () => { alive = false; };
  }, [onError]);

  React.useEffect(() => {
    if (!error) return undefined;
    const timer = setTimeout(() => setError(''), 8000);
    return () => clearTimeout(timer);
  }, [error]);

  React.useEffect(() => {
    if (mainRef.current) mainRef.current.scrollTop = 0;
    if (showSide && typeof onHideSide === 'function') onHideSide();
  }, [path]);

  const tools = harnesses || [];
  const defaultTool = tools.find(h => h.id === 'strix') || tools[0] || null;
  const harness = route.page === 'tool'
    ? (route.id ? tools.find(h => h.id === route.id) || defaultTool : defaultTool)
    : null;
  const Page = harness ? toolUi(harness).Page : null;
  const runTool = route.page === 'run' ? runs?.find(r => r.id === route.run)?.harness : null;
  const current = (page, extra = true) => (route.page === page && extra ? { className: 'active', 'aria-current': 'page' } : {});
  const label = id => tools.find(h => h.id === id)?.label || id;

  const foot = running.length === 1
    ? { href: runUrl(running[0].id), title: `${label(running[0].harness)} is running`, detail: running[0].target, live: true }
    : running.length
      ? { href: '#/cyber/runs', title: `${running.length} runs are active`, detail: [...new Set(running.map(r => label(r.harness)))].join(' · '), live: true }
      : { title: 'Cyber tools · idle', detail: tools.length ? `${tools.length} tool${tools.length === 1 ? '' : 's'} ready` : 'Ready' };

  const closeDrawer = () => { if (showSide && typeof onHideSide === 'function') onHideSide(); };

  return (
    <ToolUis.Provider value={TOOL_UIS}>
      <div className={`cyber-scope glitch-shell${showSide ? ' menu-open' : ''}`}>
        {showSide ? <div className="cyber-scrim" onClick={closeDrawer}/> : null}
        <aside className="glitch-sidebar" aria-label="Cyber navigation">
          <nav className="glitch-nav" aria-label="Cyber">
            <div className="glitch-nav-group">
              <div className="glitch-nav-label" id="cyber-nav-tools">Tools · run by hand</div>
              <ul aria-labelledby="cyber-nav-tools">
                {tools.map(h => {
                  const { Mark } = toolUi(h);
                  const count = runs ? runs.filter(r => r.harness === h.id).length : 0;
                  return (
                    <li key={h.id}>
                      <a href={`#/cyber/tools/${h.id}`} onClick={closeDrawer} {...current(route.page, harness?.id === h.id || runTool === h.id)}>
                        {Mark ? <Mark size={16}/> : <NavIcon name="tool"/>}
                        <span className="glitch-nav-text">{h.label}</span>
                        {running.some(r => r.harness === h.id) ? <Pip label="running"/> : count ? <span className="glitch-nav-count">{count}</span> : null}
                      </a>
                    </li>
                  );
                })}
              </ul>
              {harnesses && !tools.length ? <span className="glitch-nav-empty">No tools in this VM</span> : null}
            </div>
            <div className="glitch-nav-group">
              <div className="glitch-nav-label" id="cyber-nav-workspace">Workspace</div>
              <ul aria-labelledby="cyber-nav-workspace">
                <li>
                  <a href={BOARD_URL} onClick={closeDrawer} {...current(route.page, ['investigations', 'investigation', 'search'].includes(route.page))}>
                    <NavIcon name="ledger"/><span className="glitch-nav-text">Board</span>
                  </a>
                </li>
                <li>
                  <a href="#/cyber/runs" onClick={closeDrawer} {...current('runs')}>
                    <NavIcon name="runs"/><span className="glitch-nav-text">Runs</span>
                  </a>
                </li>
                <li>
                  <a href="#/cyber/terminal" onClick={closeDrawer} {...current('terminal')}>
                    <NavIcon name="terminal"/><span className="glitch-nav-text">Terminal</span>
                  </a>
                </li>
                <li>
                  <a href="#/cyber/companion" onClick={closeDrawer} {...current('companion')}>
                    <NavIcon name="companion"/><span className="glitch-nav-text">Companion</span>
                  </a>
                </li>
              </ul>
            </div>
          </nav>
          {foot.href ? (
            <a className={`glitch-sidebar-foot is-live tone-${foot.tone || 'accent'}`} href={foot.href} onClick={closeDrawer}>
              <span className="glitch-vm-dot" aria-hidden="true"/>
              <span><strong>{foot.title}</strong><small title={foot.detail}>{foot.detail}</small></span>
            </a>
          ) : (
            <div className="glitch-sidebar-foot">
              <span className="glitch-vm-dot" aria-hidden="true"/>
              <span><strong>{foot.title}</strong><small>{foot.detail}</small></span>
            </div>
          )}
        </aside>
        <div ref={mainRef} id="cyber-main" className={`glitch-main glitch-page-${route.page}`}>
          {route.page === 'terminal' ? <TerminalPage onError={onError}/>
            : route.page === 'companion' ? <CompanionPage key={route.query} params={new URLSearchParams(route.query)}/>
            : route.page === 'runs' ? <RunsPage runs={runs} harnesses={harnesses}/>
            : route.page === 'investigations' ? <InvestigationsPage/>
            : route.page === 'search' ? <SearchPage key={route.query} params={new URLSearchParams(route.query)}/>
            : route.page === 'investigation' ? <InvestigationPage key={route.investigation} id={route.investigation} tab={route.tab} item={route.item}
              runs={runs} sessions={conversations}/>
            : route.page === 'run' ? <RunPage key={route.run} id={route.run} tab={route.tab} item={route.item}
              runs={runs} harnesses={harnesses} actions={runActions} onError={onError}/>
            : Page ? <Page key={`${harness.id}?${route.query}`} harness={harness} params={new URLSearchParams(route.query)}
              runs={runs} busy={toolBusy(harness, runs)} refresh={refresh} actions={runActions} onError={onError}/>
            : harnesses ? <EmptyState title="No cyber tools configured" body="Configure a cyber harness on this Dyson or inspect the Board, Runs, Terminal, or Companion from the sidebar."/>
            : <p className="glitch-quiet">Loading cyber tools…</p>}
        </div>
        {error ? (
          <div className="glitch-toast" role="alert">
            <span>{error}</span>
            <button type="button" aria-label="Dismiss" onClick={() => setError('')}>×</button>
          </div>
        ) : null}
      </div>
    </ToolUis.Provider>
  );
}
