import React from 'react';
import { ConfirmModal, EmptyState, StatusBadge } from 'dyson-common-ui';
import { runUrl } from '../runs/RunViews.jsx';
import { BoundaryFields, engagementFor } from '../tools/strix/BoundaryFields.jsx';
import { approveRunRequest, listRunRequests, rejectRunRequest } from './api.js';
import { ErrorNote, when } from './Entry.jsx';
import { useLoaded } from './hooks.js';
import { plain, runRequestState, sortRunRequests, staleReason, typedHost } from './model.js';

const ID = /^[0-9a-f]{32}$/;

const EMPTY_BOUNDARY = {
  authorization: '',
  rules_of_engagement: '',
  exclusions: '',
  stop_conditions: '',
  max_requests_per_second: '',
  max_duration_minutes: '',
};

/** A boundary draft for `BoundaryFields` that starts with every field
 * empty and the automated-testing box unticked. */
function useEmptyBoundary() {
  const [boundary, setBoundary] = React.useState(EMPTY_BOUNDARY);
  const [allowed, setAllowed] = React.useState(false);
  return {
    boundary, source: null, allowed, setAllowed, summarised: false,
    edit: () => {},
    setField: (name, value) => { setBoundary(b => ({ ...b, [name]: value })); setAllowed(false); },
    reset: () => { setBoundary(EMPTY_BOUNDARY); setAllowed(false); },
  };
}

const ENFORCEMENT = 'Dyson checks the run against these terms the same way as a run you start yourself.';

function Proposer({ request }) {
  const label = plain(request.label).trim();
  return (
    <span className="glitch-runreq-who">
      {label ? <strong>{label}</strong> : <strong>Attachment {plain(request.attachment_id).slice(0, 8)}</strong>}
      {label ? <em className="glitch-declared" title="The label given when the agent was attached; nothing checks it">declared, not verified</em> : null}
    </span>
  );
}

export function RequestInstruction({ text }) {
  const value = plain(text);
  if (!value) return <p className="glitch-quiet">No instruction.</p>;
  return (
    <pre className="glitch-runreq-instruction" tabIndex={0} aria-label="Instruction, plain text, complete">{value}</pre>
  );
}

function ApproveForm({ id, request, onDone, onCancel }) {
  const [host, setHost] = React.useState('');
  const draft = useEmptyBoundary();
  const [busy, setBusy] = React.useState(false);
  const [error, setError] = React.useState(null);
  const typed = typedHost(host);
  const differs = typed && request.target_host && typed !== request.target_host;
  async function submit(event) {
    event.preventDefault();
    if (busy || !typed) return;
    setBusy(true); setError(null);
    try { onDone(await approveRunRequest(id, request.event_id, engagementFor(typed, draft))); } catch (err) { setError(err); }
    finally { setBusy(false); }
  }
  const hostId = `runreq-host-${plain(request.event_id).split(':').pop()}`;
  return (
    <form className="glitch-form glitch-runreq-approve" onSubmit={submit} aria-label="Approve with your engagement boundary">
      <p className="glitch-approval-scope">
        Type the program's rules for this run yourself. Nothing here is filled in from the request or from earlier runs.
      </p>
      <label className="glitch-field" htmlFor={hostId}>In-scope host
        <input id={hostId} value={host} onChange={e => setHost(e.target.value)} required maxLength={253}
          spellCheck="false" autoComplete="off" autoCapitalize="off" placeholder="shop.example.com"/>
        <small>Exactly one host name, no scheme or path. The run may test only this host.</small>
      </label>
      {host.trim() && !typed ? <p className="glitch-ledger-error tone-danger" role="alert">Enter a host name only, like shop.example.com.</p> : null}
      {differs ? (
        <p className="glitch-ledger-error tone-warn" role="note">
          This is not the host the request names (<code>{plain(request.target_host)}</code>). The run is checked against the host you type.
        </p>
      ) : null}
      <BoundaryFields host={typed} draft={draft} enforcement={ENFORCEMENT}/>
      <ErrorNote error={error} what="run request"/>
      <div className="glitch-approval-actions">
        <button type="submit" className="btn btn-primary" disabled={busy || !typed}>{busy ? 'Approving…' : 'Approve and start the run'}</button>
        <button type="button" className="btn" disabled={busy} onClick={onCancel}>Cancel</button>
      </div>
    </form>
  );
}

function RunRequestCard({ id, request, onChanged }) {
  const [mode, setMode] = React.useState('');
  const [busy, setBusy] = React.useState('');
  const [error, setError] = React.useState(null);
  const [done, setDone] = React.useState(null);
  const [label, tone] = runRequestState(request.state);
  const pending = request.state === 'pending';
  const seq = plain(request.event_id).split(':').pop();
  const runId = plain(request.run_id || done?.run?.id);

  async function decide(kind) {
    setBusy(kind); setError(null);
    try {
      const answer = kind === 'approve' ? await approveRunRequest(id, request.event_id, null) : await rejectRunRequest(id, request.event_id);
      setDone({ kind, run: answer?.run || null });
      setMode('');
      onChanged();
    } catch (err) { setError(err); setMode(''); }
    finally { setBusy(''); }
  }

  return (
    <li className={`glitch-runreq is-${plain(request.state)}`}>
      <article aria-labelledby={`runreq-${seq}`}>
        <header className="glitch-entry-head">
          <span className="glitch-entry-kind" id={`runreq-${seq}`}>Run request</span>
          <StatusBadge tone={tone}>{label}</StatusBadge>
          <Proposer request={request}/>
          <span className="glitch-entry-when" title={plain(request.at)}>{when(request.at)}</span>
          <code className="glitch-entry-seq" title={plain(request.event_id)}>#{seq}</code>
        </header>
        <dl className="glitch-runreq-facts">
          <dt>Tool</dt><dd>{plain(request.harness)}</dd>
          <dt>Mode</dt><dd>{request.mode ? plain(request.mode) : 'Default'}</dd>
          <dt>Target</dt><dd><code className="glitch-wrap">{plain(request.target)}</code></dd>
          <dt>Target host</dt><dd>{request.target_host ? <code>{plain(request.target_host)}</code> : 'None (not a web address)'}</dd>
        </dl>
        <h4 className="glitch-runreq-h">Instruction</h4>
        <RequestInstruction text={request.instruction}/>
        {request.state === 'stale' ? (
          <p className="glitch-ledger-error tone-neutral" role="note">
            This request can no longer be approved. {staleReason(request.stale_reason)}
          </p>
        ) : null}
        {request.state === 'approved' || done?.kind === 'approve' ? (
          <p className="glitch-quiet">
            Approved{request.decided_at ? ` ${when(request.decided_at)}` : ''}.
            {ID.test(runId) ? <> <a href={runUrl(runId)}>Open run {runId.slice(0, 8)}</a></> : null}
          </p>
        ) : null}
        {request.state === 'rejected' ? <p className="glitch-quiet">Rejected{request.decided_at ? ` ${when(request.decided_at)}` : ''}.</p> : null}
        <ErrorNote error={error} what="run request"/>
        {pending && !done && mode !== 'form' ? (
          <div className="glitch-approval-actions">
            <button type="button" className="btn btn-primary" disabled={Boolean(busy)}
              onClick={() => setMode(request.needs_engagement ? 'form' : 'confirm')}>Approve…</button>
            <button type="button" className="btn" disabled={Boolean(busy)} onClick={() => decide('reject')}>
              {busy === 'reject' ? 'Rejecting…' : 'Reject'}
            </button>
          </div>
        ) : null}
        {pending && !done && mode === 'form' ? (
          <ApproveForm id={id} request={request} onCancel={() => setMode('')}
            onDone={answer => { setDone({ kind: 'approve', run: answer?.run || null }); setMode(''); onChanged(); }}/>
        ) : null}
      </article>
      {mode === 'confirm' ? (
        <ConfirmModal title="Approve this run?" confirmLabel="Approve and start" cancelLabel="Cancel" busy={busy === 'approve'}
          onConfirm={() => decide('approve')} onCancel={() => setMode('')}>
          {`${plain(request.harness)} runs on ${plain(request.target)} as you, with the instruction shown. This tool needs no engagement boundary.`}
        </ConfirmModal>
      ) : null}
    </li>
  );
}

export function useRunRequests(id, version) {
  const loaded = useLoaded(() => listRunRequests(id), `${id}:${version}`);
  const pending = (loaded.value?.requests || []).filter(r => r.state === 'pending').length;
  return { ...loaded, pending };
}

export function RunRequests({ id, loaded }) {
  const { value, error, reload } = loaded;
  const requests = sortRunRequests(value?.requests);
  return (
    <div className="glitch-ledger-tl">
      <p className="glitch-quiet">
        An attached analyst can propose a run. It starts only if you approve it here, as you, inside an engagement boundary you type.
        Text in a request may come from a target: read the whole instruction before you approve.
      </p>
      {error ? <ErrorNote error={error} what="run requests"/> : null}
      {!value && !error ? <p className="glitch-quiet">Loading…</p> : null}
      {value && !requests.length ? <EmptyState glyph="⌁" title="No run requests">Requests from an attached analyst appear here.</EmptyState> : null}
      {requests.length ? (
        <ul className="glitch-runreqs" aria-label="Run requests, waiting first">
          {requests.map(r => <RunRequestCard key={r.event_id} id={id} request={r} onChanged={reload}/>)}
        </ul>
      ) : null}
    </div>
  );
}
