import React from 'react';
import { ConfirmModal, Modal, StatusBadge } from 'dyson-common-ui';
import { DEFAULT_TTL, MAX_LABEL, createAttachment, revokeAttachment, swarmAttachments } from './api.js';
import { ErrorNote, when } from './Entry.jsx';
import { refreshLedgerStatus, useLedgerStatus } from './hooks.js';
import { GateBanner } from './Investigations.jsx';
import { ATTACHMENT_STATE, attachmentState, plain } from './model.js';

const SERVER_NAME = 'glitch-board';
const PLAIN_NAMES = [SERVER_NAME, 'glitch-ledger'];
const LIFETIMES = [
  [60 * 60, '1 hour'],
  [8 * 60 * 60, '8 hours'],
  [DEFAULT_TTL, '24 hours'],
  [3 * 24 * 60 * 60, '3 days'],
  [7 * 24 * 60 * 60, '7 days (longest)'],
];

const unix = seconds => (seconds ? new Date(seconds * 1000).toLocaleString([], { dateStyle: 'medium', timeStyle: 'short' }) : '');

function serverNameFor(reviewer, rows) {
  const taken = rows.some(r => r.live && r.reviewer_instance_id === reviewer && PLAIN_NAMES.includes(r.server_name));
  return taken ? `${SERVER_NAME}-<first 8 characters of the new attachment ID>` : SERVER_NAME;
}

function Label({ label }) {
  const text = plain(label).trim();
  return text
    ? <span><strong>{text}</strong> <em className="glitch-declared">declared</em></span>
    : <span><strong>Unlabelled reviewer</strong></span>;
}

function State({ row }) {
  const [text, tone] = ATTACHMENT_STATE[attachmentState(row)];
  return <StatusBadge tone={tone}>{text}</StatusBadge>;
}

function Risks() {
  return (
    <div className="glitch-ledger-risks" role="note" aria-label="Before you attach a box">
      <p><strong>What the reviewer reads leaves this VM's cyber route.</strong> The box sends whatever it reads from this investigation to its own model provider, on whatever plan or route that box uses.</p>
      <p><strong>The box is a general agent box.</strong> It may have internet access and other MCP servers. Text in a finding can be chosen by a target and may try to make the reviewer send investigation data elsewhere; the Board cannot prevent that. Use a box with no other MCP servers attached.</p>
      <p>A reviewer writes reviews, notes, questions, replies and status proposals for this one investigation. They are shown as suggestions; nothing it writes changes a status.</p>
    </div>
  );
}

function CreateForm({ investigation, rows, onCreated }) {
  const [reviewer, setReviewer] = React.useState('');
  const [label, setLabel] = React.useState('');
  const [evidence, setEvidence] = React.useState(false);
  const [ttl, setTtl] = React.useState(DEFAULT_TTL);
  const [busy, setBusy] = React.useState(false);
  const [error, setError] = React.useState(null);
  const box = reviewer.trim();
  async function submit(event) {
    event.preventDefault();
    if (busy || !box) return;
    setBusy(true); setError(null);
    try {
      const made = await createAttachment({ investigation_id: investigation, reviewer_instance_id: box, label, evidence, ttl_seconds: ttl });
      setReviewer(''); setLabel(''); setEvidence(false); setTtl(DEFAULT_TTL);
      onCreated(made);
    } catch (err) {
      setError(err);
      if (err.status === 502) refreshLedgerStatus();
    }
    finally { setBusy(false); }
  }
  return (
    <form className="glitch-form" onSubmit={submit} aria-labelledby="attach-new">
      <h3 id="attach-new" className="glitch-ledger-h3">Attach a reviewer</h3>
      <label className="glitch-field">Reviewer box
        <input value={reviewer} onChange={e => setReviewer(e.target.value)} required maxLength={128} spellCheck="false" autoComplete="off"
          placeholder="The box's instance ID"/>
        <small>One of your own agent boxes, by the instance ID Swarm shows for it. Not a cyber VM. Swarm checks that it is yours.</small>
      </label>
      <label className="glitch-field"><span className="glitch-field-row">Label <em>optional</em></span>
        <input value={label} onChange={e => setLabel(e.target.value)} maxLength={MAX_LABEL} placeholder="Mythos review"/>
        <small>Shown on everything it writes, marked "declared": nothing verifies it.</small>
      </label>
      <label className="glitch-field">Role
        <select value="reviewer" disabled><option value="reviewer">Reviewer</option></select>
        <small>Reviewer is the only role.</small>
      </label>
      <label className="glitch-check-row">
        <input type="checkbox" checked={evidence} onChange={e => setEvidence(e.target.checked)}/>
        <span>Let it read report excerpts (evidence). Off by default; the choice is recorded on the Board.</span>
      </label>
      <label className="glitch-field">Lifetime
        <select value={ttl} onChange={e => setTtl(Number(e.target.value))}>
          {LIFETIMES.map(([seconds, text]) => <option key={seconds} value={seconds}>{text}</option>)}
        </select>
      </label>
      <p className="glitch-ledger-server">The box will see an MCP server named <code>{serverNameFor(box, rows)}</code>.</p>
      <ErrorNote error={error} what="box or investigation"/>
      <button type="submit" className="btn btn-primary glitch-start" disabled={busy || !box}>{busy ? 'Attaching…' : 'Attach reviewer'}</button>
    </form>
  );
}

export function AttachmentsDialog({ investigation, recorded, onClose, onChanged }) {
  const [rows, setRows] = React.useState(null);
  const [error, setError] = React.useState(null);
  const [done, setDone] = React.useState(null);
  const [revoking, setRevoking] = React.useState(null);
  const [busy, setBusy] = React.useState(false);
  const ledger = useLedgerStatus();
  const load = React.useCallback(async () => {
    try { setRows((await swarmAttachments()).attachments || []); setError(null); } catch (err) { setRows([]); setError(err); }
  }, []);
  React.useEffect(() => { load(); }, [load]);
  const mine = (rows || []).filter(r => r.investigation_id === investigation);
  const only = (recorded || []).filter(r => !mine.some(m => m.id === r.attachment_id));

  async function revoke() {
    setBusy(true);
    try {
      const answer = await revokeAttachment(revoking.id);
      setDone({ kind: 'revoked', answer });
      setRevoking(null);
      await load(); onChanged();
    } catch (err) { setError(err); setRevoking(null); }
    finally { setBusy(false); }
  }

  return (
    <Modal label="Attached reviewers" className="modal cyber-scope glitch-compose glitch-attach" scrimClassName="modal-scrim glitch-compose-scrim"
      onClose={onClose} closeOnScrimClick={false}>
      <div className="glitch-compose-head">
        <h2>Attached reviewers</h2>
        <button type="button" className="btn btn-sm btn-ghost" aria-label="Close" onClick={onClose}>×</button>
      </div>
      <div className="glitch-attach-body">
        <Risks/>
        <GateBanner status={ledger.status}/>
        <ErrorNote error={error} what="attachment"/>
        {done?.kind === 'created' ? (
          <p className="glitch-ledger-banner tone-ok" role="status">
            Attached. The box sees the server <code>{plain(done.answer.attachment?.server_name)}</code>.
            {done.answer.mcp_synced ? '' : ' Swarm stored the attachment but could not update the box\'s MCP servers yet; restart the box if the server does not appear.'}
          </p>
        ) : done?.kind === 'revoked' ? (
          <p className="glitch-ledger-banner tone-ok" role="status">
            Revoked. Swarm refuses the box's Board calls from now on.
            {done.answer.glitch_notified ? '' : ' The Board has not recorded the detach yet.'}
            {done.answer.mcp_synced ? '' : ' The server may still be listed on the box until it next syncs.'}
          </p>
        ) : null}
        <section aria-label="Attachments">
          <h3 className="glitch-ledger-h3">On this investigation</h3>
          {rows === null ? <p className="glitch-quiet">Loading…</p> : !mine.length && !only.length ? <p className="glitch-quiet">None.</p> : (
            <ul className="glitch-attach-list">
              {mine.map(r => (
                <li key={r.id}>
                  <div>
                    <Label label={r.label}/>
                    <small>Box <code>{plain(r.reviewer_instance_id)}</code> · server <code>{plain(r.server_name)}</code> · {r.evidence ? 'reads report excerpts' : 'no report excerpts'}</small>
                    <small>{r.revoked_at ? `Revoked ${unix(r.revoked_at)}` : attachmentState(r) === 'live' ? `Until ${unix(r.expires_at)}` : `Expired ${unix(r.expires_at)}`}</small>
                  </div>
                  <span className="glitch-inline">
                    <State row={r}/>
                    {attachmentState(r) === 'live' ? <button type="button" className="btn btn-sm btn-ghost-danger" onClick={() => setRevoking(r)}>Revoke</button> : null}
                  </span>
                </li>
              ))}
              {only.map(r => (
                <li key={r.attachment_id}>
                  <div>
                    <Label label={r.label}/>
                    <small>Recorded on the Board {when(r.attached_at)} by {plain(r.attached_by)}{r.detached_at ? `, detached ${when(r.detached_at)}` : ''}; Swarm does not list it.</small>
                  </div>
                  <State row={r}/>
                </li>
              ))}
            </ul>
          )}
        </section>
        <CreateForm investigation={investigation} rows={rows || []} onCreated={answer => { setDone({ kind: 'created', answer }); load(); onChanged(); }}/>
      </div>
      {revoking ? (
        <ConfirmModal title="Revoke this reviewer?" confirmLabel="Revoke" cancelLabel="Keep" busy={busy}
          onConfirm={revoke} onCancel={() => setRevoking(null)}>
          Swarm refuses the box's Board calls at once and removes the server from it. What it already wrote stays on the Board.
        </ConfirmModal>
      ) : null}
    </Modal>
  );
}
