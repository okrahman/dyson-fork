import React from 'react';
import { PageHeader, SegmentedControl } from 'dyson-common-ui';
import { api, fileUrl } from '../../api.js';
import { Markdown } from '../../runs/Markdown.jsx';
import { HandRunNote, RunWorkspace, startRun } from '../../runs/RunViews.jsx';
import { ImagescanMark } from './ImagescanMark.jsx';
import { upgradeMarkdown } from './upgrades.js';

const MODES = [['standard', 'Standard'], ['quick', 'Quick']];
const MODE_HINT = {
  standard: 'Every severity, plus embedded secrets',
  quick: 'Critical and high only, no secret scan',
};
const LOCAL = ['./', '../', '/'];
const UPGRADES = 'imagescan-upgrades.json';

function ImagescanForm({ harness, busy, draft, target: initialTarget, onStarted, onError, filing }) {
  const [target, setTarget] = React.useState(initialTarget || '');
  const [mode, setMode] = React.useState('standard');
  const [starting, setStarting] = React.useState(false);
  const targetRef = React.useRef(null);
  const local = LOCAL.some(prefix => target.trim().startsWith(prefix));

  React.useEffect(() => {
    if (!draft) return;
    setTarget(draft.target || ''); setMode(draft.mode || 'standard');
    targetRef.current?.focus();
  }, [draft]);

  async function submit(event) {
    event.preventDefault();
    if (busy || starting || !target.trim()) return;
    setStarting(true);
    try {
      const run = await startRun(harness, filing, { target: target.trim(), mode });
      setTarget('');
      onStarted(run.id);
    } catch (err) { onError(err.message); }
    finally { setStarting(false); }
  }

  return (
    <form className="glitch-form" onSubmit={submit}
      onKeyDown={e => { if (e.key === 'Enter' && (e.metaKey || e.ctrlKey)) submit(e); }}>
      <label className="glitch-field">Image or path
        <input ref={targetRef} autoFocus value={target} required maxLength={4096} onChange={e => setTarget(e.target.value)}
          placeholder="alpine:3.12, ghcr.io/owner/app:1.0 or ./k8s" autoComplete="off" spellCheck="false"/>
        <small>{!target.trim() ? 'A public image (name:tag, registry/owner/name:tag, name@sha256:…) or infrastructure-as-code under /workspace.'
          : local ? 'Configuration: Dockerfiles, Kubernetes, Terraform, Helm and compose files, checked in this VM with no network.'
            : 'Container image: Trivy pulls it from its registry. Private images cannot be scanned.'}</small>
      </label>
      <div className="glitch-field">
        <span>Depth</span>
        <SegmentedControl label="Depth" value={mode} onChange={setMode} options={MODES} className="glitch-seg"/>
        <small>{MODE_HINT[mode]}</small>
      </div>
      <button className="btn btn-primary glitch-start" type="submit" disabled={Boolean(busy) || starting || !target.trim()} title="Ctrl/⌘ + Enter">
        {starting ? 'Starting…' : busy ? busy : 'Start scan'}<kbd>⌘↵</kbd>
      </button>
      <small className="glitch-footnote">Uses no tokens. Secret values are never written to the reports.</small>
    </form>
  );
}

export function ImagescanUpgradeBanner({ run }) {
  const finished = run.status === 'completed' || run.status === 'findings';
  const [plan, setPlan] = React.useState(undefined);
  React.useEffect(() => {
    if (run.params?.kind !== 'image' || !finished) return undefined;
    let live = true;
    api(fileUrl(run.id, UPGRADES))
      .then(body => live && setPlan(typeof body === 'string' ? JSON.parse(body) : body))
      .catch(() => live && setPlan(null));
    return () => { live = false; };
  }, [run.id, run.params?.kind, finished]);
  if (!plan) return null;
  const count = Array.isArray(plan.upgrades) ? plan.upgrades.length : 0;
  return (
    <details className="glitch-run-boundary" open>
      <summary>What to upgrade{count ? ` · ${count} package${count === 1 ? '' : 's'}` : ''}</summary>
      <Markdown source={upgradeMarkdown(plan, 10)}/>
    </details>
  );
}

export function ImagescanTool({ harness, runs, busy, refresh, params, actions, onError }) {
  const target = params?.get('target') || '';
  return (
    <>
      <PageHeader eyebrow="Image scan"
        title={<span className="glitch-tool-title"><ImagescanMark size={30}/>{harness.label}</span>}
        description="Trivy scans a container image for vulnerable packages, misconfiguration and embedded secrets, or checks infrastructure-as-code in the workspace. Results lead with what to upgrade.">
        <HandRunNote label={harness.label}/>
      </PageHeader>
      <RunWorkspace harness={harness} runs={runs} busy={busy} refresh={refresh} params={params} compose={target} noun="Scan"
        onError={onError} actions={actions} empty="Scan an image or its configuration"
        form={props => <ImagescanForm harness={harness} target={target} onError={onError} {...props}/>}/>
    </>
  );
}
