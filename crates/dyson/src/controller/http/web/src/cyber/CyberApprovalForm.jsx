import React from 'react';
import { useApi } from '../hooks/useApi.js';
import { api, setCyberClient } from './api.js';
import { boundaryRun, rememberedRun } from './tools/strix/boundary.js';
import { BoundaryFields, engagementFor, useBoundaryDraft } from './tools/strix/BoundaryFields.jsx';
import './styles/cyber.css';

// Live-target authorization form rendered inside Dyson's ElicitationModal when
// a paused run asks for human input carrying `cyber_approval: { harness, host,
// target }`. Reuses Glitch's BoundaryFields and pre-fills from the most recent
// run on the same host when available, then submits the exact flat engagement
// boundary object Rust's `dyson-cyber` expects as `content`.
export function CyberApprovalForm({ prompt, busy, error, onApprove, onDecline }) {
  const client = useApi();
  setCyberClient(client);

  const approval = prompt?.cyber_approval || {};
  const harness = approval.harness || '';
  const host = approval.host || '';
  const target = approval.target || '';
  const [runs, setRuns] = React.useState(null);

  React.useEffect(() => {
    setCyberClient(client);
  }, [client]);

  React.useEffect(() => {
    let alive = true;
    api('/api/cyber/runs')
      .then(list => { if (alive && Array.isArray(list)) setRuns(list); })
      .catch(() => { /* best-effort prefill only */ });
    return () => { alive = false; };
  }, [client]);

  const remembered = harness === 'strix'
    ? rememberedRun(runs, host)
    : (boundaryRun(runs, host) || rememberedRun(runs, host));
  const draft = useBoundaryDraft(remembered);

  function submit(event) {
    event.preventDefault();
    if (busy || !host) return;
    onApprove(engagementFor(host, draft));
  }

  return (
    <form
      className="glitch-approval cyber-approval-form"
      aria-labelledby={`cyber-approval-${prompt?.id || 'pending'}`}
      onSubmit={submit}
    >
      <div className="glitch-approval-head">
        <h3 id={`cyber-approval-${prompt?.id || 'pending'}`}>
          Authorize live testing of <code>{host || target || 'target'}</code>
        </h3>
        <p>
          Dyson asked to run{harness ? <> <code>{harness}</code></> : ' a live scan'} against{' '}
          <code className="glitch-wrap">{target || host}</code>. The agent cannot authorize a live host itself: confirm the program's rules for this exact host, or decline.
        </p>
        {prompt?.message ? <p className="cyber-approval-msg">{prompt.message}</p> : null}
      </div>
      <BoundaryFields host={host} draft={draft}/>
      <p className="glitch-approval-scope">
        Once authorized, Dyson may test <code>{host}</code> under these rules in this conversation without asking again. Any other host needs your answer.
      </p>
      {error ? <p className="glitch-ledger-error tone-danger" role="alert">{error}</p> : null}
      <div className="glitch-approval-actions">
        <button type="submit" className="btn btn-primary" disabled={busy || !host}>
          {busy ? 'Authorizing…' : 'Authorize this host'}
        </button>
        <button type="button" className="btn" disabled={busy} onClick={onDecline}>
          {busy ? 'Working…' : 'Decline'}
        </button>
      </div>
    </form>
  );
}
