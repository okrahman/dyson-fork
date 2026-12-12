import React from 'react';
// The run views every harness tool shares: the scan list, a run's findings,
// report, live output and files, cancel and run-again. A tool brings its own
// form and header and composes these with <RunWorkspace>; a run also has its
// own full page, <RunPage>.
import { ConfirmModal, EmptyState, Modal, SegmentedControl, StatusBadge, copyText } from 'dyson-common-ui';
import { ACTIVE, OUTCOMES, STATUS, runStatus, ago, api, duration, fileUrl, notMine, stamp } from '../api.js';
import { Markdown } from './Markdown.jsx';
import { fetchOutput, outputTail } from './output.js';
import { SEVERITIES, SEVERITY_LABEL, counts, findingMarkdown, loadFindings } from './findings.js';
import { useInvestigationChoice } from '../ledger/hooks.js';
import { InvestigationLink, InvestigationPicker } from '../ledger/Picker.jsx';
import { investigationUrl, requestInvestigation } from '../ledger/model.js';
import { runRequest } from '../ledger/api.js';

/** The tool UI registry, provided by CyberWorkspace: a run reads its tool's
 * `RunBanner` and every tool's `FindingAction` from it. A context, not an
 * import, because the registry imports the tool pages, which import this
 * module. */
export const ToolUis = React.createContext({});

export function Status({ status, label: shown }) {
  const [label, tone] = STATUS[status] || [status, 'neutral'];
  if (shown) return <StatusBadge tone={tone}>{shown}</StatusBadge>;
  return <StatusBadge tone={tone} pulse={ACTIVE.has(status)}>{label}</StatusBadge>;
}

export function Severity({ level, children }) {
  return <span className={`glitch-sev sev-${level}`}>{children || SEVERITY_LABEL[level]}</span>;
}

export function Icon({ name }) {
  const paths = {
    expand: <path d="M9.5 2.75h3.75V6.5M13 3 8.5 7.5M6.5 13.25H2.75V9.5M3 13l4.5-4.5"/>,
    chevron: <path d="m6 4 4 4-4 4"/>,
    back: <path d="M10 3.5 5.5 8l4.5 4.5"/>,
    plus: <path d="M8 3v10M3 8h10"/>,
    file: <><path d="M9.25 1.75H4.5a1 1 0 0 0-1 1v10.5a1 1 0 0 0 1 1h7a1 1 0 0 0 1-1V5z"/><path d="M9.25 1.75V5h3.25"/></>,
    search: <><circle cx="7" cy="7" r="4.25"/><path d="m10.25 10.25 3.5 3.5"/></>,
  };
  return <svg className="glitch-icon" viewBox="0 0 16 16" fill="none" stroke="currentColor" strokeWidth="1.5" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">{paths[name]}</svg>;
}

/** The muted line under a tool page's header. */
export function HandRunNote({ label }) {
  return <p className="glitch-hand-note">You are running {label} by hand. <a href="#/">Dyson can also call it for you</a>.</p>;
}

/** Who started a run: a Dyson conversation (linked), a person approving a
 * companion's run request (linked to the request), or a person. */
export function StartedBy({ run, long }) {
  if (run.request_event) {
    const investigation = requestInvestigation(run.request_event);
    if (!long) return <span>from a companion's request</span>;
    return investigation
      ? <a className="glitch-started-by" href={investigationUrl(investigation, 'requests')}>Started from a companion's request · open the request</a>
      : <span className="glitch-started-by">Started from a companion's request</span>;
  }
  if (!run.session) return long ? null : <span>by hand</span>;
  return long
    ? <a className="glitch-started-by" href={`#/c/${encodeURIComponent(run.session)}`}>Started by agent · open the conversation</a>
    : <span className="glitch-by-glitch">by agent</span>;
}

/** `#/cyber/runs/<id>[/<tab>[/<item>]]`: a run on its own page. */
export const runUrl = (id, tab, item) => `#/cyber/runs/${id}${tab ? `/${tab}` : ''}${item ? `/${item.split('/').map(encodeURIComponent).join('/')}` : ''}`;

function useCopy() {
  const [copied, setCopied] = React.useState('');
  const copy = React.useCallback(async (text, fallback) => {
    const result = await copyText(text || '', fallback);
    setCopied(result === 'copied' ? 'Copied' : result === 'selected' ? 'Press ⌘C' : 'Copy failed');
    setTimeout(() => setCopied(''), 1500);
  }, []);
  return [copied, copy];
}

// ── Run data ────────────────────────────────────────────────────────────

/** A run's report files and findings, followed while it runs. */
function useRunData(run, onError) {
  const [files, setFiles] = React.useState(null);
  const [data, setData] = React.useState({ findings: null, report: '' });
  const active = ACTIVE.has(run.status);
  const seen = React.useRef('');
  React.useEffect(() => {
    let live = true;
    seen.current = '';
    const load = async () => {
      try {
        const list = await api(`/api/cyber/runs/${run.id}/files`);
        const key = list.join('\n');
        const next = key !== seen.current || active ? await loadFindings(run.id, list) : null;
        if (!live) return;
        seen.current = key;
        setFiles(list);
        if (next) setData(next);
      } catch (err) { if (live) { setFiles(f => f || []); onError(err.message); } }
    };
    load();
    const timer = active ? setInterval(() => { if (!document.hidden) load(); }, 5000) : null;
    return () => { live = false; if (timer) clearInterval(timer); };
  }, [run.id, active, onError]);
  return { files, ...data };
}

// ── Findings ────────────────────────────────────────────────────────────

function SeveritySummary({ findings, onPick }) {
  const tally = counts(findings);
  const total = SEVERITIES.reduce((n, s) => n + tally[s], 0);
  const setAside = (findings || []).filter(f => f.setAside).length;
  return (
    <div className="glitch-summary" aria-label="Findings by severity">
      <div className="glitch-summary-total">
        <strong>{total}</strong>
        <span>finding{total === 1 ? '' : 's'}{setAside ? <small> · {setAside} set aside</small> : null}</span>
      </div>
      <div className="glitch-summary-bar" aria-hidden="true">
        {total ? SEVERITIES.filter(s => tally[s]).map(s => <i key={s} className={`sev-${s}`} style={{ flexGrow: tally[s] }}/>) : <i className="sev-none"/>}
      </div>
      <div className="glitch-summary-counts">
        {SEVERITIES.map(s => (
          <button type="button" key={s} className={`glitch-count sev-${s}`} disabled={!tally[s]} onClick={() => onPick(s)}>
            <strong>{tally[s]}</strong><span>{SEVERITY_LABEL[s]}</span>
          </button>
        ))}
      </div>
    </div>
  );
}

function Finding({ run, finding, open, onToggle, onFile }) {
  const [copied, copy] = useCopy();
  const uis = React.useContext(ToolUis);
  const ref = React.useRef(null);
  React.useEffect(() => {
    if (open && ref.current && location.hash.includes('/findings/')) ref.current.scrollIntoView({ block: 'nearest' });
  }, [open]);
  const meta = [finding.where, ...finding.facts.filter(([k]) => k === 'CWE' || k === 'CVSS').map(([k, v]) => k === 'CVSS' ? `CVSS ${v}` : v)].filter(Boolean);
  return (
    <li ref={ref} className={`glitch-finding ${open ? 'open' : ''} ${finding.setAside ? 'set-aside' : ''}`}>
      <button type="button" className="glitch-finding-head" aria-expanded={open} onClick={onToggle}>
        <Severity level={finding.severity}/>
        <span className="glitch-finding-title">
          <strong>{finding.title}</strong>
          {meta.length ? <small>{meta.map((m, i) => <span key={i}>{m}</span>)}</small> : null}
        </span>
        {finding.setAside ? <span className="glitch-finding-flag">Set aside</span> : null}
        {finding.id ? <code className="glitch-finding-id">{finding.id}</code> : null}
        <Icon name="chevron"/>
      </button>
      {open ? (
        <div className="glitch-finding-body">
          {finding.where || finding.facts.length ? (
            <dl className="glitch-facts">
              {finding.where ? <div className="wide"><dt>Location</dt><dd><code>{finding.where}</code></dd></div> : null}
              {finding.facts.map(([k, v]) => <div key={k}><dt>{k}</dt><dd>{v}</dd></div>)}
            </dl>
          ) : null}
          <Markdown source={finding.body}/>
          <div className="glitch-finding-actions">
            <button type="button" className="btn btn-sm" onClick={() => copy(findingMarkdown(finding))}>{copied || 'Copy as Markdown'}</button>
            {finding.file && onFile ? <button type="button" className="btn btn-sm btn-ghost" onClick={() => onFile(finding.file)}><Icon name="file"/>Source file</button> : null}
            {/* Per-finding actions of any tool (registry `FindingAction`; Strix: Retest). */}
            {run ? Object.entries(uis).filter(([, ui]) => ui.FindingAction).map(([id, { FindingAction }]) => <FindingAction key={id} run={run} finding={finding}/>) : null}
          </div>
        </div>
      ) : null}
    </li>
  );
}

function FindingsView({ run, findings, active, status, harness, filter, setFilter, item, go }) {
  const [query, setQuery] = React.useState('');
  const [showSetAside, setShowSetAside] = React.useState(false);
  const tally = counts(findings);
  const setAside = findings.filter(f => f.setAside).length;
  const q = query.trim().toLowerCase();
  const shown = findings.filter(f => (showSetAside || !f.setAside || f.key === item)
    && (filter === 'all' || f.severity === filter)
    && (!q || [f.title, f.where, f.id, ...f.facts.map(([, v]) => v)].join('\n').toLowerCase().includes(q)));

  if (!findings.length) {
    return (
      <EmptyState glyph={active ? '⌁' : '✓'} title={active ? 'No findings yet' : 'No findings'}>
        {active ? `Findings appear here as ${harness} confirms them.`
          : status === 'paused' ? 'No findings were recorded before the budget limit; coverage is incomplete.'
          : 'This run finished without reporting any findings.'}
      </EmptyState>
    );
  }
  return (
    <div className="glitch-findings">
      <div className="glitch-findings-bar">
        <div className="glitch-filter" role="group" aria-label="Severity">
          <button type="button" aria-pressed={filter === 'all'} onClick={() => setFilter('all')}>All <span>{findings.length - setAside}</span></button>
          {SEVERITIES.filter(s => tally[s]).map(s => (
            <button type="button" key={s} aria-pressed={filter === s} className={`sev-${s}`} onClick={() => setFilter(s)}>
              <i aria-hidden="true"/>{SEVERITY_LABEL[s]} <span>{tally[s]}</span>
            </button>
          ))}
        </div>
        <label className="glitch-search">
          <Icon name="search"/>
          <input type="search" value={query} onChange={e => setQuery(e.target.value)} placeholder="Search findings" aria-label="Search findings"/>
        </label>
        {setAside ? (
          <label className="glitch-toggle">
            <input type="checkbox" checked={showSetAside} onChange={e => setShowSetAside(e.target.checked)}/>
            Show {setAside} set aside
          </label>
        ) : null}
      </div>
      {shown.length ? (
        <ul className="glitch-finding-list">
          {shown.map(f => (
            <Finding key={f.key} run={run} finding={f} open={item === f.key}
              onToggle={() => go('findings', item === f.key ? '' : f.key)}
              onFile={file => go('files', file)}/>
          ))}
        </ul>
      ) : <p className="muted small glitch-findings-none">No findings match.</p>}
    </div>
  );
}

// ── Reports and output ──────────────────────────────────────────────────

export const MAX_PREVIEW = 1024 * 1024;

function pretty(file, text) {
  if (!file.endsWith('.json')) return text;
  try { return JSON.stringify(JSON.parse(text), null, 2); } catch { return text; }
}

function ReportViewer({ runId, file, onError, flush }) {
  const [text, setText] = React.useState(null);
  const [mode, setMode] = React.useState('rendered');
  const [copied, copy] = useCopy();
  const body = React.useRef(null);
  const markdown = file.endsWith('.md');
  React.useEffect(() => {
    let live = true;
    setText(null);
    api(fileUrl(runId, file)).then(t => live && setText(t)).catch(err => { if (live) { setText(''); onError(err.message); } });
    return () => { live = false; };
  }, [runId, file, onError]);
  const shown = text === null ? '' : pretty(file, text);
  const truncated = shown.length > MAX_PREVIEW;
  const preview = truncated ? shown.slice(0, MAX_PREVIEW) : shown;
  const parts = file.split('/');
  const name = parts.pop();

  return (
    <section className={`glitch-viewer ${flush ? 'flush' : ''}`}>
      <div className="glitch-viewer-bar">
        <div className="glitch-viewer-name" title={file}>
          <Icon name="file"/><strong>{name}</strong>{parts.length ? <small>{parts.join('/')}</small> : null}
        </div>
        <div className="glitch-viewer-actions">
          {markdown ? <SegmentedControl label="Report view" value={mode} onChange={setMode}
            options={[['rendered', 'Rendered'], ['source', 'Source']]}/> : null}
          <button type="button" className="btn btn-sm" onClick={() => copy(text, body.current)} disabled={!text}>{copied || 'Copy'}</button>
          <a className="btn btn-sm" href={fileUrl(runId, file)} download={name}>Download</a>
        </div>
      </div>
      <div ref={body} className="glitch-viewer-body">
        {text === null ? <p className="muted small glitch-viewer-note">Loading…</p>
          : markdown && mode === 'rendered' ? <Markdown source={preview}/>
          : <pre>{preview}</pre>}
        {truncated ? <p className="muted small glitch-viewer-note">Preview truncated at 1 MiB. Copy or download for the whole report.</p> : null}
      </div>
    </section>
  );
}

function FilesView({ runId, files, item, go, onError }) {
  const current = files.includes(item) ? item : files[0];
  const groups = [];
  for (const f of files) {
    const dir = f.includes('/') ? f.slice(0, f.lastIndexOf('/')) : '';
    const group = groups.find(g => g.dir === dir) || (groups.push({ dir, files: [] }), groups[groups.length - 1]);
    group.files.push(f);
  }
  return (
    <div className="glitch-files">
      <nav className="glitch-file-list" aria-label="Report files">
        {groups.map(g => (
          <div key={g.dir} className="glitch-file-group">
            <div className="glitch-file-dir" title={g.dir || 'run directory'}>{g.dir || 'run directory'}</div>
            {g.files.map(f => (
              <button type="button" key={f} className={f === current ? 'active' : ''} aria-current={f === current}
                onClick={() => go('files', f)} title={f}>
                <Icon name="file"/>{f.split('/').pop()}
              </button>
            ))}
          </div>
        ))}
      </nav>
      <ReportViewer key={current} runId={runId} file={current} onError={onError}/>
    </div>
  );
}

function OutputView({ run, onError }) {
  const [output, setOutput] = React.useState(null);
  const [following, setFollowing] = React.useState(true);
  const [copied, copy] = useCopy();
  const pre = React.useRef(null);
  const active = ACTIVE.has(run.status);
  // Polls fetch only what is new since the last offset (see output.js).
  React.useEffect(() => {
    let live = true;
    let busy = false;
    const tail = outputTail();
    const load = () => {
      if (busy) return;
      busy = true;
      fetchOutput(run.id, tail.offset)
        .then(chunk => { if (live) setOutput(tail.apply(chunk)); })
        .catch(err => live && onError(err.message))
        .finally(() => { busy = false; });
    };
    load();
    const timer = active ? setInterval(() => { if (!document.hidden) load(); }, 2000) : null;
    return () => { live = false; if (timer) clearInterval(timer); };
  }, [run.id, active, onError]);
  React.useLayoutEffect(() => {
    if (following && pre.current) pre.current.scrollTop = pre.current.scrollHeight;
  }, [output, following]);
  return (
    <div className="glitch-output">
      <div className="glitch-output-bar">
        <span>{active ? <StatusBadge tone="accent" pulse>Live</StatusBadge> : 'Final output'}<small>latest 128 KiB</small></span>
        <div>
          {!following ? <button type="button" className="btn btn-sm" onClick={() => setFollowing(true)}>↓ Latest</button> : null}
          <button type="button" className="btn btn-sm" onClick={() => copy(output, pre.current)} disabled={!output}>{copied || 'Copy'}</button>
          <a className="btn btn-sm" href={`/api/cyber/runs/${run.id}/output`} download={`${run.harness}-${run.id.slice(0, 8)}.log`}>Download</a>
        </div>
      </div>
      <pre ref={pre} tabIndex={0} aria-label="Harness output"
        onScroll={e => { const el = e.currentTarget; setFollowing(el.scrollHeight - el.scrollTop - el.clientHeight < 70); }}>
        {output === null ? 'Loading…' : output || (active ? 'Waiting for output…' : 'The harness wrote no output.')}
      </pre>
    </div>
  );
}

// ── A run ───────────────────────────────────────────────────────────────

const TABS = { findings: 'Findings', report: 'Report', output: 'Output', files: 'Files' };

/** A run's header, findings summary and tabs. `tab`/`item` are controlled:
 * `go(tab, item)` moves between them (the URL on the run page, local state
 * in a tool's workspace). */
export function RunView({ run, tab, item, go, actions, onRerun, onError, expand }) {
  const { files, findings, report } = useRunData(run, onError);
  const [confirming, setConfirming] = React.useState(false);
  const [cancelling, setCancelling] = React.useState(false);
  const [filter, setFilter] = React.useState('all');
  const active = ACTIVE.has(run.status);
  const list = files || [];

  const available = Object.keys(TABS).filter(t => t === 'output'
    || (t === 'findings' && findings !== null)
    || (t === 'report' && report)
    || (t === 'files' && list.length));
  const preferred = run.status === 'failed' || run.status === 'interrupted' || run.status === 'paused' ? 'output'
    : findings !== null && (findings.length || !active) ? 'findings'
    : report && !active ? 'report' : 'output';
  const current = available.includes(tab) ? tab : files === null ? null : preferred;
  const outcome = !active && run.status !== 'findings' && run.status !== 'completed' && OUTCOMES[run.status];
  const { RunBanner } = React.useContext(ToolUis)[run.harness] || {};
  const tally = counts(findings);
  const findingCount = SEVERITIES.reduce((n, s) => n + tally[s], 0);

  async function cancel() {
    setCancelling(true);
    try { await api(`/api/cyber/runs/${run.id}/cancel`, {}).catch(notMine('run')); } catch (err) { onError(err.message); }
    finally { setCancelling(false); setConfirming(false); }
  }

  return (
    <section className="glitch-run-view">
      <header className="glitch-run-head">
        <div className="glitch-run-title">
          <div className="glitch-run-meta">
            <Status status={run.status} label={run.harness === 'report' && run.status === 'completed' ? runStatus(run)[0] : run.status === 'completed' && findingCount ? 'Completed' : ''}/>
            <span>{run.harness}</span><span>{run.mode}</span><code title={run.id}>{run.id.slice(0, 8)}</code>
          </div>
          <h2>{run.target}</h2>
          <p>
            <StartedBy run={run} long/>
            {run.investigation ? <InvestigationLink id={run.investigation}/> : null}
            <span title={stamp(run.started_at)}>Started {ago(run.started_at)}</span>
            <span>{active ? 'Running for' : 'Took'} {duration(run)}</span>
            {run.exit_code !== undefined && run.exit_code !== null ? <span>Exit {run.exit_code}</span> : null}
          </p>
        </div>
        <div className="glitch-run-actions">
          {actions ? actions(run) : null}
          {active
            ? <button type="button" className="btn btn-ghost-danger" disabled={run.status === 'cancelling'} onClick={() => setConfirming(true)}>{run.status === 'cancelling' ? 'Cancelling…' : 'Cancel'}</button>
            : onRerun ? <button type="button" className="btn" onClick={() => onRerun(run)}>{run.harness === 'mantis' && run.status === 'paused' ? 'Resume review' : 'Run again'}</button> : null}
          {expand ? <a className="btn btn-icon" href={expand} title="Open on its own page" aria-label="Open on its own page"><Icon name="expand"/></a> : null}
        </div>
      </header>
      {run.params?.engagement ? <details className="glitch-run-boundary">
        <summary>Engagement boundary recorded for this run</summary>
        <dl>
          <dt>In-scope host</dt><dd>{run.params.engagement.in_scope_host}</dd>
          <dt>Authorization</dt><dd>{run.params.engagement.authorization}</dd>
          <dt>Program rules</dt><dd>{run.params.engagement.rules_of_engagement}</dd>
          <dt>Exclusions</dt><dd>{run.params.engagement.exclusions}</dd>
          <dt>Requested rate</dt><dd>{run.params.engagement.max_requests_per_second} requests/second{run.harness === 'strix' ? ' (instruction only)' : ''}</dd>
          <dt>Stop conditions</dt><dd>{run.params.engagement.stop_conditions}</dd>
        </dl>
      </details> : null}
      {run.instruction ? <blockquote className="glitch-run-instruction">{run.instruction}</blockquote> : null}
      {RunBanner ? <RunBanner run={run}/> : null}
      {outcome ? <div className={`glitch-outcome tone-${STATUS[run.status][1]}`}>{outcome}{run.error ? <code>{run.error}</code> : null}</div> : null}
      {findings !== null && (findings.length || !active) ? (
        <SeveritySummary findings={findings} onPick={s => { setFilter(s); go('findings', ''); }}/>
      ) : null}
      {current === null ? <p className="muted small glitch-viewer-note">Loading…</p> : (
        <>
          <nav className="glitch-tabs" role="tablist" aria-label="Run">
            {available.map(t => (
              <button type="button" role="tab" key={t} aria-selected={current === t} className={current === t ? 'active' : ''}
                onClick={() => go(t, '')}>
                {TABS[t]}
                {t === 'findings' ? <span className="glitch-tab-count">{findingCount}</span>
                  : t === 'files' ? <span className="glitch-tab-count">{list.length}</span>
                  : t === 'output' && active ? <i className="glitch-tab-live" aria-label="live"/> : null}
              </button>
            ))}
          </nav>
          <div className="glitch-tab-body" role="tabpanel">
            {current === 'findings' ? <FindingsView run={run} findings={findings} active={active} status={run.status} harness={run.harness} filter={filter} setFilter={setFilter} item={item} go={go}/>
              : current === 'report' ? <ReportViewer key={report} runId={run.id} file={report} onError={onError} flush/>
              : current === 'files' ? <FilesView runId={run.id} files={list} item={item} go={go} onError={onError}/>
              : <OutputView run={run} onError={onError}/>}
          </div>
        </>
      )}
      {confirming ? (
        <ConfirmModal title="Cancel this run?" confirmLabel="Cancel run" cancelLabel="Keep running" busy={cancelling}
          onConfirm={cancel} onCancel={() => setConfirming(false)}>
          The harness is stopped. Output and reports written so far are kept.
        </ConfirmModal>
      ) : null}
    </section>
  );
}

/** A run on its own page: `#/cyber/runs/<id>[/<tab>[/<item>]]`. */
export function RunPage({ id, tab, item, runs, harnesses, actions, onError }) {
  const listed = runs?.find(r => r.id === id);
  const [fetched, setFetched] = React.useState(null);
  React.useEffect(() => {
    if (listed) return;
    api(`/api/cyber/runs/${id}`).then(setFetched).catch(err => onError(err.message));
  }, [id, listed, onError]);
  const run = listed || fetched;
  const go = React.useCallback((t, i) => { location.hash = runUrl(id, t, i); }, [id]);
  if (!run) return <div className="glitch-card glitch-empty"><EmptyState glyph="⌁" title="Loading…"/></div>;
  const label = harnesses?.find(h => h.id === run.harness)?.label || run.harness;
  return (
    <div className="glitch-run-page">
      <a className="glitch-back" href={`#/cyber/tools/${run.harness}?run=${run.id}`}><Icon name="back"/>{label}</a>
      <div className="glitch-card">
        <RunView key={run.id} run={run} tab={tab} item={item} go={go} actions={actions} onError={onError}
          onRerun={r => { location.hash = `#/cyber/tools/${r.harness}?${r.harness === 'mantis' && r.status === 'paused' ? 'resume' : 'rerun'}=${r.id}`; }}/>
      </div>
    </div>
  );
}

// ── A tool's workspace ──────────────────────────────────────────────────

function RunList({ runs, selected, onSelect }) {
  return (
    <ul className="glitch-run-list" aria-label="Runs">
      {runs.map(run => {
        const [label, tone] = runStatus(run);
        return (
          <li key={run.id}>
            <button type="button" className={run.id === selected ? 'active' : ''} aria-current={run.id === selected}
              title={run.target} onClick={() => onSelect(run.id)}>
              <span className={`glitch-pip tone-${tone} ${ACTIVE.has(run.status) ? 'pulse' : ''}`}/>
              <span className="glitch-run-row">
                <strong>{run.target}</strong>
                <small><span className={`tone-${tone}`}>{label}</span><span>{run.mode}</span>{run.session || run.request_event ? <StartedBy run={run}/> : null}<span title={stamp(run.started_at)}>{ago(run.started_at)}</span></small>
              </span>
            </button>
          </li>
        );
      })}
    </ul>
  );
}

/** A tool's page body: its runs on the left, the selected run on the right,
 * and the tool's form in a dialog (inline while there are no runs). */
export function RunWorkspace({ harness, runs: all, busy, refresh, params, compose, form, noun, empty, onError, actions }) {
  const runs = all ? all.filter(r => r.harness === harness.id) : null;
  const [selected, setSelected] = React.useState(params?.get('run') || null);
  const [view, setView] = React.useState({ tab: '', item: '' });
  const [draft, setDraft] = React.useState(null);
  const [composing, setComposing] = React.useState(Boolean(compose));
  const detail = React.useRef(null);
  const list = runs || [];
  const current = list.find(r => r.id === selected) || list[0];

  const resume = params?.get('resume');
  const rerun = resume || params?.get('rerun');
  React.useEffect(() => {
    if (!rerun || !runs) return;
    const run = runs.find(r => r.id === rerun);
    if (run) { setDraft({ ...run, resume: Boolean(resume), at: Date.now() }); setComposing(true); }
  }, [rerun, resume, Boolean(runs)]);

  function select(id) {
    setSelected(id);
    setView({ tab: '', item: '' });
    if (matchMedia('(max-width: 900px)').matches) setTimeout(() => detail.current?.scrollIntoView({ behavior: 'smooth' }), 50);
  }
  const go = React.useCallback((tab, item) => setView({ tab, item: item || '' }), []);
  const started = id => { setComposing(false); setDraft(null); select(id); refresh?.(); };
  const filing = useInvestigationChoice();
  const formBody = (
    <>
      {filing.available ? (
        <div className="glitch-form glitch-ledger-filing">
          <InvestigationPicker choice={filing} id={`filing-${harness.id}`} reads hint="The run is linked there, with its targets and findings."/>
        </div>
      ) : null}
      {form({ busy, draft, onStarted: started, filing: filing.filing })}
    </>
  );

  if (runs && !list.length) {
    return (
      <div className="glitch-first">
        <div className="glitch-card glitch-first-form">{formBody}</div>
        <div className="glitch-first-copy">
          <h2>{empty}</h2>
          <p>Every run keeps its live output, findings and reports in this VM, mirrored to your Swarm workspace.</p>
          <ul>
            <li><Severity level="critical">Findings</Severity> ranked by severity, with evidence and fixes</li>
            <li><Severity level="info">Reports</Severity> rendered, copyable and downloadable</li>
            <li><Severity level="low">Output</Severity> followed live while the harness works</li>
          </ul>
        </div>
      </div>
    );
  }

  return (
    <div className="glitch-tests">
      <aside className="glitch-card glitch-tests-side">
        <div className="glitch-side-head">
          <span>{noun}s <em>{list.length}</em></span>
          <button type="button" className="btn btn-primary btn-sm" onClick={() => { setDraft(null); setComposing(true); }}>
            <Icon name="plus"/>New {noun.toLowerCase()}
          </button>
        </div>
        {busy ? <p className="glitch-side-note">{busy}. Other tools can still run.</p> : null}
        {runs ? <RunList runs={list} selected={current?.id} onSelect={select}/> : <p className="muted small glitch-side-note">Loading…</p>}
      </aside>
      <div ref={detail} className="glitch-tests-main glitch-card">
        {current
          ? <RunView key={current.id} run={current} tab={view.tab} item={view.item} go={go} actions={actions} onError={onError}
              expand={runUrl(current.id, view.tab, view.item)}
              onRerun={run => { setDraft({ ...run, resume: run.harness === 'mantis' && run.status === 'paused', at: Date.now() }); setComposing(true); }}/>
          : <EmptyState glyph="⌁" title="Loading…"/>}
      </div>
      {composing ? (
        <Modal label={`New ${noun.toLowerCase()}`} className="modal cyber-scope glitch-compose" scrimClassName="modal-scrim glitch-compose-scrim"
          onClose={() => setComposing(false)} closeOnScrimClick={false}>
          <div className="glitch-compose-head">
            <h2>{draft ? `${draft.resume ? 'Resume review' : 'Run again'}: ${draft.target}` : `New ${noun.toLowerCase()}`}</h2>
            <button type="button" className="btn btn-sm btn-ghost" aria-label="Close" onClick={() => setComposing(false)}>×</button>
          </div>
          {formBody}
        </Modal>
      ) : null}
    </div>
  );
}

/** Starts a run of `harness` with `body`; the shared submit of every form. */
export async function startRun(harness, filing, body) {
  return api('/api/cyber/runs', runRequest(harness, filing, body));
}
