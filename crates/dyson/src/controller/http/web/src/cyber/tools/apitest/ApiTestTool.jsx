import React from 'react';
import { PageHeader, SegmentedControl } from 'dyson-common-ui';
import { targetHost } from '../strix/boundary.js';
import { BoundaryFields, engagementFor, useBoundaryDraft } from '../strix/BoundaryFields.jsx';
import { HandRunNote, RunWorkspace, startRun } from '../../runs/RunViews.jsx';
import { ApiTestMark } from './ApiTestMark.jsx';
import { boundaryRun } from './offer.js';

const MODES = [['quick', 'Quick'], ['standard', 'Standard']];
const MODE_HINT = {
  quick: 'Up to 10 generated requests per operation',
  standard: 'Up to 50 per operation, plus sequences that follow the schema\'s links',
};

const ENFORCEMENT = 'API test keeps to the request rate itself (Schemathesis\'s rate limit) and Dyson stops the run at the time limit. Exclusions are not enforced; supervise the run.';

function ApiTestForm({ harness, runs, busy, draft, target: initialTarget, schema: initialSchema, onStarted, onError, filing }) {
  const [target, setTarget] = React.useState(initialTarget || '');
  const [schema, setSchema] = React.useState(initialSchema || '');
  const [mode, setMode] = React.useState('standard');
  const [authFile, setAuthFile] = React.useState('');
  const [allMethods, setAllMethods] = React.useState(false);
  const [starting, setStarting] = React.useState(false);
  const targetRef = React.useRef(null);
  const host = targetHost(target);
  const source = (host && draft?.params?.engagement?.in_scope_host === host ? draft : null) || boundaryRun(runs, host);
  const boundary = useBoundaryDraft(source);

  React.useEffect(() => {
    if (!draft) return;
    setTarget(draft.target); setMode(draft.mode || 'standard');
    setSchema(draft.params?.schema || '');
    setAuthFile('');
    setAllMethods(false);
    boundary.reset();
    targetRef.current?.focus();
  }, [draft]);
  React.useEffect(() => { boundary.setAllowed(false); }, [host]);

  async function submit(event) {
    event.preventDefault();
    if (busy || starting) return;
    setStarting(true);
    try {
      const run = await startRun(harness, filing, {
        target: target.trim(), schema: schema.trim(), mode, auth_file: authFile.trim(),
        all_methods: allMethods, engagement: engagementFor(host, boundary),
      });
      setAllMethods(false);
      boundary.reset();
      onStarted(run.id);
    } catch (err) { onError(err.message); }
    finally { setStarting(false); }
  }

  return (
    <form className="glitch-form" onSubmit={submit}
      onKeyDown={e => { if (e.key === 'Enter' && (e.metaKey || e.ctrlKey)) submit(e); }}>
      <label className="glitch-field">API base URL
        <input ref={targetRef} autoFocus value={target} required maxLength={2048}
          onChange={e => { if (targetHost(e.target.value) !== host) boundary.setAllowed(false); setTarget(e.target.value); }}
          placeholder="https://api.example.com or https://example.com/api" autoComplete="off" spellCheck="false"/>
        <small>Every request goes to this host, whatever servers the schema names.</small>
      </label>
      <label className="glitch-field">
        <span className="glitch-field-row">Schema <em>optional</em></span>
        <input value={schema} maxLength={2048} onChange={e => setSchema(e.target.value)}
          placeholder="https://api.example.com/openapi.json or ./openapi.yaml" autoComplete="off" spellCheck="false"/>
        <small>An OpenAPI or Swagger document on the same host, or a file under /workspace. Empty: tried at /openapi.json, /swagger.json, /v3/api-docs, /api-docs and similar.</small>
      </label>
      <div className="glitch-field">
        <span>Depth</span>
        <SegmentedControl label="Depth" value={mode} onChange={setMode} options={MODES} className="glitch-seg"/>
        <small>{MODE_HINT[mode]}</small>
      </div>
      <label className="glitch-field">
        <span className="glitch-field-row">Auth file <em>optional</em></span>
        <input value={authFile} maxLength={1024} onChange={e => setAuthFile(e.target.value)}
          placeholder="./api-auth.txt" autoComplete="off" spellCheck="false"/>
        <small>A file under /workspace with one <code>Name: value</code> header per line, such as <code>Authorization: Bearer …</code>. It is read when the run starts; the values never appear in the run's output or reports. Only you can choose it: the agent never sends credentials. Keep one file per host.</small>
      </label>
      <label className="glitch-check-row">
        <input type="checkbox" checked={allMethods} onChange={e => setAllMethods(e.target.checked)}/>
        <span>Also test methods that change data (POST, PUT, PATCH, DELETE)</span>
      </label>
      {allMethods
        ? <small className="glitch-check tone-danger" role="alert">Generated requests will create, change and delete data on the target. Use this only on a test environment you can reset.</small>
        : <small>Off: only GET, HEAD and OPTIONS operations are tested.</small>}
      <fieldset className="glitch-engagement">
        <legend>Engagement boundary</legend>
        <BoundaryFields host={host} draft={boundary} enforcement={ENFORCEMENT} rateNote="Schemathesis keeps to this rate."/>
      </fieldset>
      <button className="btn btn-primary glitch-start" type="submit" disabled={Boolean(busy) || starting} title="Ctrl/⌘ + Enter">
        {starting ? 'Starting…' : busy ? busy : 'Start test'}<kbd>⌘↵</kbd>
      </button>
      <small className="glitch-footnote">Test APIs you own or have permission to assess.</small>
    </form>
  );
}

export function ApiTestTool({ harness, runs, busy, refresh, params, actions, onError }) {
  const target = params?.get('target') || '';
  const schema = params?.get('schema') || '';
  return (
    <>
      <PageHeader eyebrow="API testing"
        title={<span className="glitch-tool-title"><ApiTestMark size={30}/>{harness.label}</span>}
        description="Schemathesis generates requests from an API's OpenAPI schema and checks every answer: server errors, responses that break the schema, invalid input that is accepted, and auth that is ignored. Deterministic, without a model.">
        <HandRunNote label={harness.label}/>
      </PageHeader>
      <RunWorkspace harness={harness} runs={runs} busy={busy} refresh={refresh} params={params} compose={target} noun="Test"
        onError={onError} actions={actions} empty="Test an API against its schema"
        form={props => <ApiTestForm harness={harness} runs={runs} target={target} schema={schema} onError={onError} {...props}/>}/>
    </>
  );
}
