import React from 'react';
import { PageHeader } from 'dyson-common-ui';
import { HandRunNote, RunWorkspace, startRun } from '../../runs/RunViews.jsx';

function GenericForm({ harness, busy, draft, onStarted, onError, filing }) {
  const [target, setTarget] = React.useState('');
  const [instruction, setInstruction] = React.useState('');
  React.useEffect(() => { if (draft) { setTarget(draft.target); setInstruction(draft.instruction || ''); } }, [draft]);
  async function submit(event) {
    event.preventDefault();
    try { onStarted((await startRun(harness, filing, { target, instruction })).id); setTarget(''); setInstruction(''); }
    catch (err) { onError(err.message); }
  }
  return (
    <form className="glitch-form" onSubmit={submit}>
      <label className="glitch-field">Target<input value={target} onChange={e => setTarget(e.target.value)} required/></label>
      <label className="glitch-field"><span className="glitch-field-row">Instructions <em>optional</em></span>
        <textarea rows={3} value={instruction} onChange={e => setInstruction(e.target.value)}/></label>
      <button className="btn btn-primary glitch-start" type="submit" disabled={Boolean(busy)}>{busy || 'Start'}</button>
    </form>
  );
}

export function GenericTool({ harness, runs, busy, refresh, params, actions, onError }) {
  return (
    <>
      <PageHeader eyebrow="Testing tool" title={harness.label}><HandRunNote label={harness.label}/></PageHeader>
      <RunWorkspace harness={harness} runs={runs} busy={busy} refresh={refresh} params={params} noun="Run"
        onError={onError} actions={actions} empty={`Start a ${harness.label} run`}
        form={props => <GenericForm harness={harness} onError={onError} {...props}/>}/>
    </>
  );
}
