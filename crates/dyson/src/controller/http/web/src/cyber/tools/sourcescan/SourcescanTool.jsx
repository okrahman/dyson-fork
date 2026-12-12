import React from 'react';
import { Combobox, PageHeader, SegmentedControl } from 'dyson-common-ui';
import { api, fileUrl } from '../../api.js';
import { HandRunNote, RunWorkspace, startRun } from '../../runs/RunViews.jsx';
import { SourcescanMark } from './SourcescanMark.jsx';
import { mantisHandoff } from './offer.js';

const MODES = [['quick', 'Quick'], ['standard', 'Standard']];
const MODE_HINT = {
  quick: 'The latest commit, Semgrep\'s default rules',
  standard: 'Adds Semgrep\'s audit rules and the last 500 commits of history for secrets',
};
const LOCAL = ['./', '../', '/'];
const isLocal = value => LOCAL.some(prefix => value.startsWith(prefix));

function SourcescanForm({ harness, busy, draft, target: initialTarget, onStarted, onError, filing }) {
  const [target, setTarget] = React.useState(initialTarget || '');
  const [check, setCheck] = React.useState(null);
  const [branch, setBranch] = React.useState('');
  const [mode, setMode] = React.useState('quick');
  const [starting, setStarting] = React.useState(false);
  const targetRef = React.useRef(null);
  const value = target.trim();
  const local = isLocal(value);
  const checked = !local && check?.result && check.target === value ? check.result : null;

  const runCheck = React.useCallback(async (text, wanted) => {
    const typed = text.trim();
    if (!typed || isLocal(typed)) return;
    setCheck({ target: typed, checking: true });
    try {
      const result = await api(`/api/cyber/harnesses/${harness.id}/check`, { target: typed });
      setCheck({ target: typed, result });
      setBranch(current => {
        const want = wanted || current;
        return result.branches.includes(want) ? want : result.default_branch || result.branches[0] || '';
      });
    } catch (err) {
      setCheck({ target: typed, error: err.message });
      setBranch('');
    }
  }, [harness.id]);

  React.useEffect(() => { if (initialTarget) runCheck(initialTarget); }, [initialTarget, runCheck]);

  React.useEffect(() => {
    if (!draft) return;
    const again = draft.params?.target || draft.target || '';
    setTarget(again); setMode(draft.mode || 'quick');
    runCheck(again, draft.params?.branch);
    targetRef.current?.focus();
  }, [draft, runCheck]);

  const ready = local ? Boolean(value) : Boolean(checked && branch);
  async function submit(event) {
    event.preventDefault();
    if (busy || starting || !ready) return;
    setStarting(true);
    try {
      const run = await startRun(harness, filing, local ? { target: value, mode } : { target: value, branch, mode });
      onStarted(run.id);
    } catch (err) { onError(err.message); }
    finally { setStarting(false); }
  }

  const branchOptions = (checked?.branches || []).map(b => ({
    value: b, label: b, hint: b === checked.default_branch ? 'default' : undefined,
  }));
  return (
    <form className="glitch-form" onSubmit={submit}
      onKeyDown={e => { if (e.key === 'Enter' && (e.metaKey || e.ctrlKey)) submit(e); }}>
      <div className="glitch-field">
        <label htmlFor="sourcescan-target">Source</label>
        <div className="glitch-inline">
          <input id="sourcescan-target" ref={targetRef} autoFocus value={target} required maxLength={4096}
            onChange={e => setTarget(e.target.value)}
            onBlur={() => { if (value && !local && check?.target !== value) runCheck(target); }}
            onKeyDown={e => { if (e.key === 'Enter' && !(e.metaKey || e.ctrlKey) && !local) { e.preventDefault(); runCheck(target); } }}
            placeholder="owner/repo, https://github.com/owner/repo or ./path" autoComplete="off" spellCheck="false"/>
          {local ? null : <button type="button" className="btn" disabled={!value || check?.checking}
            onClick={() => runCheck(target)}>{check?.checking ? 'Checking…' : 'Check'}</button>}
        </div>
        {local
          ? <small>A directory under /workspace in this VM, with its git history in standard mode.</small>
          : check?.error && check.target === value
            ? <small className="glitch-check tone-danger" role="alert">{check.error}</small>
            : checked
              ? <small className="glitch-check tone-ok">Reachable{checked.via ? ` through ${checked.via} (private: read as one snapshot, no history)` : ''} · {checked.branches.length}{checked.truncated ? '+' : ''} branch{checked.branches.length === 1 ? '' : 'es'}</small>
              : <small>A GitHub repository or a ./path under /workspace. Public repositories are cloned; private ones are read through a GitHub MCP server attached to this VM.</small>}
      </div>
      {local ? null : (
        <div className="glitch-field">
          <span>Branch</span>
          <Combobox options={branchOptions} value={branch} disabled={!checked} ariaLabel="Branch"
            placeholder={checked ? 'Search branches' : 'Check the repository first'}
            onSelect={option => setBranch(option.value)} onClear={() => setBranch('')}/>
        </div>
      )}
      <div className="glitch-field">
        <span>Depth</span>
        <SegmentedControl label="Depth" value={mode} onChange={setMode} options={MODES} className="glitch-seg"/>
        <small>{MODE_HINT[mode]}</small>
      </div>
      <button className="btn btn-primary glitch-start" type="submit" disabled={Boolean(busy) || starting || !ready} title="Ctrl/⌘ + Enter">
        {starting ? 'Starting…' : busy ? busy : 'Start scan'}<kbd>⌘↵</kbd>
      </button>
      <small className="glitch-footnote">Rule-based findings: fast, but blind to logic and authorization flaws. Hand a repository scan to Mantis for those.</small>
    </form>
  );
}

export function SourcescanRunActions({ run }) {
  const [opening, setOpening] = React.useState(false);
  if ((run.status !== 'completed' && run.status !== 'findings') || !run.params?.repository) return null;
  async function open() {
    setOpening(true);
    let findings = [];
    try {
      const raw = await api(fileUrl(run.id, 'glitch-findings.json'));
      const written = typeof raw === 'string' ? JSON.parse(raw) : raw;
      if (Array.isArray(written?.findings)) findings = written.findings;
    } catch { /* no findings file: Mantis gets the generic focus */ }
    location.hash = mantisHandoff(run, findings);
  }
  return <button type="button" className="btn btn-primary" disabled={opening} onClick={open}>Review with Mantis</button>;
}

export function SourcescanTool({ harness, runs, busy, refresh, params, actions, onError }) {
  const target = params?.get('target') || '';
  return (
    <>
      <PageHeader eyebrow="Source scan"
        title={<span className="glitch-tool-title"><SourcescanMark size={30}/>{harness.label}</span>}
        description="Semgrep, Trivy and gitleaks scan a repository or a local directory for code flaws, vulnerable dependencies and committed secrets, in minutes and without a model. Secret values are redacted. Hand the findings to Mantis for an AI review.">
        <HandRunNote label={harness.label}/>
      </PageHeader>
      <RunWorkspace harness={harness} runs={runs} busy={busy} refresh={refresh} params={params} compose={target} noun="Scan"
        onError={onError} actions={actions} empty="Scan a repository's source"
        form={props => <SourcescanForm harness={harness} target={target} onError={onError} {...props}/>}/>
    </>
  );
}
