import React from 'react';
import { Combobox, PageHeader, SegmentedControl } from 'dyson-common-ui';
import { api, stamp } from '../../api.js';
import { rememberedRun, targetHost } from './boundary.js';
import { BoundaryFields, engagementFor, useBoundaryDraft } from './BoundaryFields.jsx';
import { HandRunNote, RunWorkspace, runUrl, startRun } from '../../runs/RunViews.jsx';
import { StrixMark } from './StrixMark.jsx';
import { useRetestSource } from './Retest.jsx';
import { retestTarget } from './retest.js';

const MODES = [['quick', 'Quick'], ['standard', 'Standard'], ['deep', 'Deep']];
const MODE_HINT = { quick: 'Focused checks', standard: 'Routine testing', deep: 'Thorough review' };

function useMantisRuns(onError) {
  const [runs, setRuns] = React.useState([]);
  React.useEffect(() => {
    api('/api/cyber/runs?harness=mantis')
      .then(list => setRuns(list.filter(r => r.status === 'completed' || r.status === 'findings')))
      .catch(err => onError(err.message));
  }, [onError]);
  return runs;
}

function StrixForm({ harness, runs, busy, draft, target: initialTarget, mantisRun: initialMantis, retest: initialRetest, onStarted, onError, filing }) {
  const [target, setTarget] = React.useState(initialTarget || '');
  const [retest, setRetest] = React.useState(initialRetest || null);
  const [mode, setMode] = React.useState(initialRetest ? 'quick' : 'standard');
  const [instruction, setInstruction] = React.useState('');
  const [mantisRun, setMantisRun] = React.useState(initialMantis || '');
  const [starting, setStarting] = React.useState(false);
  const targetRef = React.useRef(null);
  const mantisRuns = useMantisRuns(onError);
  const mantisSource = mantisRuns.find(r => r.id === mantisRun);
  const webTarget = target && !['./', '../', '/'].some(prefix => target.startsWith(prefix));
  const host = targetHost(target);
  const retesting = useRetestSource(retest, runs, onError);
  const fixedTarget = retest ? retestTarget(retesting.source) : '';
  const forHost = run => (host && run?.params?.engagement?.in_scope_host === host ? run : null);
  const source = forHost(draft) || forHost(retesting.source) || rememberedRun(runs, host);
  const boundary = useBoundaryDraft(source);

  React.useEffect(() => {
    if (!draft) return;
    setTarget(draft.target); setInstruction(draft.instruction || '');
    setMode(draft.params?.retest_run ? draft.params.scan_mode || 'quick' : draft.mode);
    setMantisRun(draft.params?.mantis_run || '');
    setRetest(draft.params?.retest_run ? { run: draft.params.retest_run, finding: draft.params.finding } : null);
    boundary.reset();
    targetRef.current?.focus();
  }, [draft]);
  React.useEffect(() => { boundary.setAllowed(false); }, [host]);
  React.useEffect(() => { if (initialRetest) { setRetest(initialRetest); setMode('quick'); } }, [initialRetest]);
  React.useEffect(() => { if (fixedTarget) setTarget(fixedTarget); }, [fixedTarget]);

  async function submit(event) {
    event.preventDefault();
    if (busy || starting || (retest && !fixedTarget)) return;
    setStarting(true);
    try {
      const engagement = webTarget ? engagementFor(host, boundary) : undefined;
      const fields = retest ? { retest_run: retest.run, finding: retest.finding } : { mantis_run: mantisRun };
      const run = await startRun(harness, filing, { target, mode, instruction, ...fields, engagement });
      setTarget(''); setInstruction(''); setMantisRun(''); setRetest(null);
      boundary.reset();
      onStarted(run.id);
    } catch (err) { onError(err.message); }
    finally { setStarting(false); }
  }

  return (
    <form className="glitch-form" onSubmit={submit}
      onKeyDown={e => { if (e.key === 'Enter' && (e.metaKey || e.ctrlKey)) submit(e); }}>
      {retest ? <div className="glitch-field">
        <span className="glitch-field-row">Retest <button type="button" className="btn btn-sm btn-ghost" onClick={() => { setRetest(null); setMode('standard'); }}>Plain scan instead</button></span>
        <small>
          Strix replays only finding <a href={runUrl(retest.run, 'findings', retest.finding)}><code>{retest.finding}</code></a>
          {retesting.finding ? <> ({retesting.finding.title})</> : null}
          {retesting.source ? <> from the run of {retesting.source.target}</> : null}, against the same target, and records whether it is fixed.
        </small>
        {retesting.error ? <small className="glitch-check tone-danger" role="alert">{retesting.error}</small>
          : retesting.source && !fixedTarget ? <small className="glitch-check tone-danger" role="alert">Strix cannot test this run's target.</small> : null}
      </div> : null}
      <label className="glitch-field">Target
        <input ref={targetRef} autoFocus value={target} required maxLength={4096} readOnly={Boolean(retest)}
          onChange={e => { if (targetHost(e.target.value) !== host) boundary.setAllowed(false); setTarget(e.target.value); }}
          placeholder="https://app.example.com" autoComplete="off" spellCheck="false"/>
        <small>HTTP(S) URL for an active test, or a path under /workspace for a local test.</small>
      </label>
      {webTarget ? <fieldset className="glitch-engagement">
        <legend>Engagement boundary</legend>
        <BoundaryFields host={host} draft={boundary}/>
      </fieldset> : null}
      <div className="glitch-field">
        <span>Depth</span>
        <SegmentedControl label="Depth" value={mode} onChange={setMode} options={MODES} className="glitch-seg"/>
        <small>{MODE_HINT[mode]}</small>
      </div>
      {retest ? null : <div className="glitch-field">
        <span className="glitch-field-row">Mantis findings <em>optional</em></span>
        <Combobox ariaLabel="Mantis findings" value={mantisRun} placeholder={mantisRuns.length ? 'None' : 'No finished Mantis reviews'}
          disabled={!mantisRuns.length}
          options={mantisRuns.map(r => ({ value: r.id, label: r.target, hint: `${r.status === 'findings' ? 'findings' : 'no findings'} · ${stamp(r.started_at)}` }))}
          onSelect={option => setMantisRun(option.value)} onClear={() => setMantisRun('')}/>
        <small>{mantisSource ? 'Strix gets this review\'s findings. Enter the separately authorized test target above.' : 'Strix can also run Mantis itself when source review would help.'}</small>
      </div>}
      <label className="glitch-field">
        <span className="glitch-field-row">Instructions <em>optional</em></span>
        <textarea rows={3} maxLength={16000} value={instruction} onChange={e => setInstruction(e.target.value)}
          placeholder="Focus on authentication and access control…"/>
      </label>
      <button className="btn btn-primary glitch-start" type="submit" disabled={Boolean(busy) || starting || Boolean(retest && !fixedTarget)} title="Ctrl/⌘ + Enter">
        {starting ? 'Starting…' : busy ? busy : retest ? 'Start retest' : 'Start scan'}<kbd>⌘↵</kbd>
      </button>
      <small className="glitch-footnote">Test targets you own or have permission to assess.</small>
    </form>
  );
}

export function StrixTool({ harness, runs, busy, refresh, params, actions, onError }) {
  const mantisRun = params?.get('mantis') || '';
  const retestRun = params?.get('retest') || '';
  const finding = params?.get('finding') || '';
  const retest = React.useMemo(() => (retestRun && finding ? { run: retestRun, finding } : null), [retestRun, finding]);
  const target = params?.get('target') || '';
  return (
    <>
      <PageHeader eyebrow="Penetration testing"
        title={<span className="glitch-tool-title"><StrixMark size={30}/>{harness.label}</span>}
        description="An autonomous agent that probes a target like an attacker, with every call routed through swarm-cyber.">
        <HandRunNote label={harness.label}/>
      </PageHeader>
      <RunWorkspace key={retest ? `${retestRun}/${finding}` : 'scan'} harness={harness} runs={runs} busy={busy} refresh={refresh} params={params} compose={mantisRun || target || retest} noun="Scan"
        onError={onError} actions={actions} empty="Point Strix at a target"
        form={props => <StrixForm harness={harness} runs={runs} target={target} mantisRun={mantisRun} retest={retest} onError={onError} {...props}/>}/>
    </>
  );
}
