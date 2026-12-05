import React from 'react';
import { Combobox, PageHeader, SegmentedControl } from 'dyson-common-ui';
import { api } from '../../api.js';
import { HandRunNote, RunWorkspace, startRun } from '../../runs/RunViews.jsx';
import { MantisMark } from './MantisMark.jsx';

const MODES = [['auto', 'Auto'], ['file-by-file', 'File by file'], ['cross-functional', 'Cross-file']];
const MODE_HINT = {
  auto: 'Mantis picks how to cover the repository',
  'file-by-file': 'One review of every file',
  'cross-functional': 'Hunts defects that span files',
};

function MantisForm({ harness, busy, draft, repository: initialRepository, branch: initialBranch, focus: initialFocus, onStarted, onError, filing }) {
  const resuming = Boolean(draft?.resume);
  const [repository, setRepository] = React.useState(initialRepository || '');
  const [check, setCheck] = React.useState(null);
  const [branch, setBranch] = React.useState('');
  const [mode, setMode] = React.useState('auto');
  const [instruction, setInstruction] = React.useState(initialFocus || '');
  const [maxDuration, setMaxDuration] = React.useState('30');
  const [tokenBudget, setTokenBudget] = React.useState('100000');
  const [starting, setStarting] = React.useState(false);
  const repositoryRef = React.useRef(null);
  const checked = check?.result && check.repository === repository.trim() ? check.result : null;

  const runCheck = React.useCallback(async (text, wanted) => {
    const value = text.trim();
    if (!value) return;
    setCheck({ repository: value, checking: true });
    try {
      const result = await api(`/api/cyber/harnesses/${harness.id}/check`, { repository: value });
      setCheck({ repository: value, result });
      setBranch(current => {
        const want = wanted || current;
        return result.branches.includes(want) ? want : result.default_branch || result.branches[0] || '';
      });
    } catch (err) {
      setCheck({ repository: value, error: err.message });
      setBranch('');
    }
  }, [harness.id]);

  React.useEffect(() => { if (initialRepository) runCheck(initialRepository, initialBranch); }, [initialRepository, initialBranch, runCheck]);

  React.useEffect(() => {
    if (!draft) return;
    const repo = draft.params?.repository || '';
    setRepository(repo); setMode(draft.mode || 'auto'); setInstruction(draft.instruction || '');
    setMaxDuration(String(draft.params?.max_duration_minutes || 30));
    setTokenBudget(String(draft.params?.token_budget || 100000));
    if (draft.resume) {
      const savedBranch = draft.params?.branch || '';
      setBranch(savedBranch);
      setCheck({ repository: repo, result: { repository: repo, branches: [savedBranch], default_branch: savedBranch } });
    } else {
      runCheck(repo, draft.params?.branch);
      repositoryRef.current?.focus();
    }
  }, [draft, runCheck]);

  async function submit(event) {
    event.preventDefault();
    if (busy || starting || !checked || !branch) return;
    setStarting(true);
    try {
      const run = await startRun(harness, filing, {
        repository: checked.repository, branch, mode, instruction,
        max_duration_minutes: Number(maxDuration), token_budget: Number(tokenBudget),
        ...(resuming ? { resume_from: draft.id } : {}),
      });
      setInstruction('');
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
      {resuming ? <p className="glitch-footnote">Resuming the saved checkpoint for {draft.target}. The scope and checkout are fixed; these limits apply to this segment.</p> : <>
      <div className="glitch-field">
        <label htmlFor="mantis-repository">Repository</label>
        <div className="glitch-inline">
          <input id="mantis-repository" ref={repositoryRef} autoFocus value={repository} required maxLength={300}
            onChange={e => setRepository(e.target.value)}
            onBlur={() => { if (repository.trim() && check?.repository !== repository.trim()) runCheck(repository); }}
            onKeyDown={e => { if (e.key === 'Enter' && !(e.metaKey || e.ctrlKey)) { e.preventDefault(); runCheck(repository); } }}
            placeholder="owner/repo or https://github.com/owner/repo" autoComplete="off" spellCheck="false"/>
          <button type="button" className="btn" disabled={!repository.trim() || check?.checking}
            onClick={() => runCheck(repository)}>{check?.checking ? 'Checking…' : 'Check'}</button>
        </div>
        {check?.error && check.repository === repository.trim()
          ? <small className="glitch-check tone-danger" role="alert">{check.error}</small>
          : checked
            ? <small className="glitch-check tone-ok">Reachable{checked.via ? ` through ${checked.via} (private: read as one snapshot, no history)` : ''} · {checked.branches.length}{checked.truncated ? '+' : ''} branch{checked.branches.length === 1 ? '' : 'es'}</small>
            : <small>A GitHub repository. Public ones are cloned; private ones are read through a GitHub MCP server attached to this VM.</small>}
      </div>
      <div className="glitch-field">
        <span>Branch</span>
        <Combobox options={branchOptions} value={branch} disabled={!checked} ariaLabel="Branch"
          placeholder={checked ? 'Search branches' : 'Check the repository first'}
          onSelect={option => setBranch(option.value)} onClear={() => setBranch('')}/>
      </div>
      <div className="glitch-field">
        <span>Coverage</span>
        <SegmentedControl label="Coverage" value={mode} onChange={setMode} options={MODES} className="glitch-seg"/>
        <small>{MODE_HINT[mode]}</small>
      </div>
      <label className="glitch-field">
        <span className="glitch-field-row">Focus <em>optional</em></span>
        <textarea rows={3} maxLength={4000} value={instruction} onChange={e => setInstruction(e.target.value)}
          placeholder="Look for authorization bypasses in the API handlers…"/>
      </label>
      </>}
      <label className="glitch-field">Maximum review duration (minutes)
        <input type="number" min="1" max="120" step="1" required value={maxDuration}
          onChange={e => setMaxDuration(e.target.value)}/>
        <small>Dyson stops the review when this limit is reached.</small>
      </label>
      <label className="glitch-field">Token budget
        <input type="number" min="10000" max="500000" step="10000" required value={tokenBudget}
          onChange={e => setTokenBudget(e.target.value)}/>
        <small>Sets the Mantis run budget; default 100,000 tokens. Large repositories may pause before findings at this limit.</small>
      </label>
      <button className="btn btn-primary glitch-start" type="submit" disabled={Boolean(busy) || starting || !checked || !branch} title="Ctrl/⌘ + Enter">
        {starting ? 'Starting…' : busy ? busy : resuming ? 'Resume review' : 'Start review'}<kbd>⌘↵</kbd>
      </button>
      <small className="glitch-footnote">Findings are AI-generated hypotheses: verify before reporting.</small>
    </form>
  );
}

/** Hands a finished Mantis run to Strix, which tests its findings. */
export function MantisRunActions({ run }) {
  if (run.status !== 'completed' && run.status !== 'findings') return null;
  return <a className="btn btn-primary" href={`#/cyber/tools/strix?mantis=${run.id}`}>Test with Strix</a>;
}

export function MantisTool({ harness, runs, busy, refresh, params, actions, onError }) {
  const repository = params?.get('repository') || '';
  const branch = params?.get('branch') || '';
  const focus = (params?.get('focus') || '').slice(0, 4000);
  return (
    <>
      <PageHeader eyebrow="Source review"
        title={<span className="glitch-tool-title"><MantisMark size={30}/>{harness.label}</span>}
        description="Google's Mantis reviews a GitHub repository's source for vulnerabilities, with every call routed through swarm-cyber. Hand its findings to Strix to test them.">
        <HandRunNote label={harness.label}/>
      </PageHeader>
      <RunWorkspace harness={harness} runs={runs} busy={busy} refresh={refresh} params={params} compose={repository} noun="Review"
        onError={onError} actions={actions} empty="Review a repository's source"
        form={props => <MantisForm harness={harness} repository={repository} branch={branch} focus={focus} onError={onError} {...props}/>}/>
    </>
  );
}
