import React from 'react';
import { PageHeader } from 'dyson-common-ui';
import { api, ago, stamp } from '../../api.js';
import { HandRunNote, RunWorkspace, Severity, ToolUis, runUrl, startRun } from '../../runs/RunViews.jsx';
import { SEVERITIES, counts, loadFindings } from '../../runs/findings.js';
import { ReportMark } from './ReportMark.jsx';
import { defaultSelection, reportableRuns } from './offer.js';

const MAX_RUNS = 20;
const SCANNED = 40;

function useReportable(runs) {
  const candidates = React.useMemo(() => reportableRuns(runs).slice(0, SCANNED), [runs]);
  const key = candidates.map(r => `${r.id}:${r.status}`).join(',');
  const cache = React.useRef(new Map());
  const [rows, setRows] = React.useState(null);
  React.useEffect(() => {
    let live = true;
    (async () => {
      const out = [];
      for (const run of candidates) {
        const cacheKey = `${run.id}:${run.status}`;
        if (!cache.current.has(cacheKey)) {
          try {
            const files = await api(`/api/cyber/runs/${run.id}/files`);
            const { findings } = await loadFindings(run.id, files);
            cache.current.set(cacheKey, counts(findings));
          } catch { cache.current.set(cacheKey, null); }
        }
        const tally = cache.current.get(cacheKey);
        const total = tally ? SEVERITIES.reduce((n, s) => n + tally[s], 0) : 0;
        if (total) out.push({ run, tally, total });
      }
      if (live) setRows(out);
    })();
    return () => { live = false; };
  }, [key]);
  return runs ? rows : null;
}

function ReportForm({ harness, harnesses, runs, busy, draft, onStarted, onError, filing }) {
  const rows = useReportable(runs);
  const uis = React.useContext(ToolUis);
  const [title, setTitle] = React.useState('');
  const [selected, setSelected] = React.useState(null);
  const [starting, setStarting] = React.useState(false);

  React.useEffect(() => {
    if (rows && selected === null) setSelected(defaultSelection(rows.map(r => r.run), draft?.params?.runs, MAX_RUNS));
  }, [rows, selected, draft]);
  React.useEffect(() => {
    if (!draft) return;
    setTitle(draft.params?.title || '');
    setSelected(null);
  }, [draft]);

  const chosen = selected || [];
  const toggle = id => setSelected(current => (current || []).includes(id)
    ? current.filter(x => x !== id)
    : [...(current || []), id]);
  const all = rows ? rows.map(r => r.run.id).slice(0, MAX_RUNS) : [];
  const label = id => harnesses?.find(h => h.id === id)?.label || id;

  async function submit(event) {
    event.preventDefault();
    if (busy || starting || !chosen.length || chosen.length > MAX_RUNS) return;
    setStarting(true);
    try {
      const run = await startRun(harness, filing, { runs: chosen, title: title.trim() });
      setTitle('');
      setSelected(null);
      onStarted(run.id);
    } catch (err) { onError(err.message); }
    finally { setStarting(false); }
  }

  return (
    <form className="glitch-form" onSubmit={submit}
      onKeyDown={e => { if (e.key === 'Enter' && (e.metaKey || e.ctrlKey)) submit(e); }}>
      <label className="glitch-field">
        <span className="glitch-field-row">Title <em>optional</em></span>
        <input value={title} maxLength={200} onChange={e => setTitle(e.target.value.replace(/[\r\n]/g, ' '))}
          placeholder="Security assessment report" autoComplete="off"/>
      </label>
      <div className="glitch-field">
        <span className="glitch-field-row">
          Runs
          {rows && rows.length ? (
            <button type="button" className="btn btn-sm btn-ghost"
              onClick={() => setSelected(chosen.length ? [] : all)}>{chosen.length ? 'Clear' : `Select ${all.length < rows.length ? `newest ${all.length}` : 'all'}`}</button>
          ) : null}
        </span>
        {rows === null ? <small>Checking finished runs for findings…</small>
          : !rows.length ? <small className="glitch-check tone-danger">No finished run has findings yet. Run a scan first.</small>
          : (
            <ul className="glitch-report-runs" aria-label="Runs to report on">
              {rows.map(({ run, tally, total }) => {
                const { Mark } = uis[harnesses?.find(h => h.id === run.harness)?.ui || run.harness] || {};
                return (
                  <li key={run.id}>
                    <label className={chosen.includes(run.id) ? 'checked' : ''}>
                      <input type="checkbox" checked={chosen.includes(run.id)} onChange={() => toggle(run.id)}/>
                      <span className="glitch-row-text">
                        <strong className="glitch-mono" title={run.target}>{run.target}</strong>
                        <small>
                          <span className="glitch-row-tool">{Mark ? <Mark size={12}/> : null}{label(run.harness)}</span>
                          <span title={stamp(run.started_at)}>{ago(run.started_at)}</span>
                          {run.status !== 'findings' && run.status !== 'completed' ? <span className="tone-warn">{run.status}</span> : null}
                          <span>{total} finding{total === 1 ? '' : 's'}</span>
                        </small>
                      </span>
                      <span className="glitch-report-counts">
                        {SEVERITIES.filter(s => tally[s]).map(s => <Severity key={s} level={s}>{tally[s]} {s}</Severity>)}
                      </span>
                    </label>
                  </li>
                );
              })}
            </ul>
          )}
        {chosen.length > MAX_RUNS ? <small className="glitch-check tone-danger">A report covers at most {MAX_RUNS} runs.</small>
          : rows && rows.length ? <small>{chosen.length} of {rows.length} selected. The same issue found by several tools becomes one entry.</small> : null}
      </div>
      <button className="btn btn-primary glitch-start" type="submit" title="Ctrl/⌘ + Enter"
        disabled={Boolean(busy) || starting || !chosen.length || chosen.length > MAX_RUNS}>
        {starting ? 'Starting…' : busy ? busy : 'Write report'}<kbd>⌘↵</kbd>
      </button>
      <small className="glitch-footnote">swarm-cyber groups duplicates and suggests severities; evidence is always the tools' own. Without inference the report merges exact duplicates only and says so.</small>
    </form>
  );
}

export function ReportRunActions({ run }) {
  if (run.status !== 'completed') return null;
  return <a className="btn btn-primary" href={runUrl(run.id, 'report')}>Open report</a>;
}

export function ReportTool({ harness, runs, busy, refresh, params, actions, onError }) {
  const [harnesses, setHarnesses] = React.useState(null);
  React.useEffect(() => { api('/api/cyber/harnesses').then(setHarnesses).catch(() => setHarnesses([])); }, []);
  return (
    <>
      <PageHeader eyebrow="Engagement report"
        title={<span className="glitch-tool-title"><ReportMark size={30}/>{harness.label}</span>}
        description="Turns the findings of finished runs into one report: duplicates across tools merged, ordered by severity, with findings a retest did not reproduce marked and what was not tested.">
        <HandRunNote label={harness.label}/>
      </PageHeader>
      <RunWorkspace harness={harness} runs={runs} busy={busy} refresh={refresh} params={params} compose={params?.get('compose')} noun="Report"
        onError={onError} actions={actions} empty="Write an engagement report"
        form={props => <ReportForm harness={harness} harnesses={harnesses} runs={runs} onError={onError} {...props}/>}/>
    </>
  );
}
