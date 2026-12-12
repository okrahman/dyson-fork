import React from 'react';
import { ConfirmModal, EmptyState, StatusBadge } from 'dyson-common-ui';
import { Icon, runUrl } from '../runs/RunViews.jsx';
import {
  bindConversation, deleteInvestigation, getTarget, getThread, ledgerAttachments, listFindings, listTargets, overrideGate, postEvent,
} from './api.js';
import { AttachmentsDialog } from './Attachments.jsx';
import { ActorChips, Entry, ErrorNote, LedgerText, LocalNotice, when } from './Entry.jsx';
import { GateBanner } from './Investigations.jsx';
import { LinkLine, SearchResults } from './Search.jsx';
import { RunRequests, useRunRequests } from './RunRequests.jsx';
import { reloadInvestigations, useInvestigation, useLedgerStatus, useLoaded } from './hooks.js';
import {
  BOARD_URL, FINDING_STATUS, POST_KINDS, RELATION, captureCoverage, findingStatus, gateLine, investigationUrl, kindLabel,
  mirrorLine, plain, targetKey, threadOf,
} from './model.js';

const TABS = { timeline: 'Timeline', findings: 'Findings', targets: 'Targets', requests: 'Run requests', status: 'Capture and mirror' };
const newKey = () => (globalThis.crypto?.randomUUID ? crypto.randomUUID() : `${Date.now()}-${Math.random()}`);

function useWrite(onDone) {
  const [busy, setBusy] = React.useState(false);
  const [error, setError] = React.useState(null);
  const run = React.useCallback(async write => {
    setBusy(true); setError(null);
    try { const value = await write(); onDone?.(value); return value; } catch (err) { setError(err); return null; }
    finally { setBusy(false); }
  }, [onDone]);
  return { busy, error, run };
}

// ── Timeline ────────────────────────────────────────────────────────────

function PostForm({ id, onPosted }) {
  const [kind, setKind] = React.useState('note');
  const [body, setBody] = React.useState('');
  const [to, setTo] = React.useState('');
  const key = React.useRef(newKey());
  const write = useWrite(onPosted);
  async function submit(event) {
    event.preventDefault();
    if (!body.trim()) return;
    const posted = await write.run(() => postEvent(id, {
      kind, body: body.trim(), data: kind === 'question' && to.trim() ? { to: to.trim() } : undefined, idempotency_key: key.current,
    }));
    if (posted) { setBody(''); setTo(''); key.current = newKey(); }
  }
  return (
    <form className="glitch-form glitch-ledger-post" onSubmit={submit} aria-label="Post to the investigation">
      <div className="glitch-ledger-post-row">
        <label className="glitch-field">Kind
          <select value={kind} onChange={e => setKind(e.target.value)}>
            {POST_KINDS.map(([value, text]) => <option key={value} value={value}>{text}</option>)}
          </select>
        </label>
        {kind === 'question' ? (
          <label className="glitch-field"><span className="glitch-field-row">For <em>optional</em></span>
            <input value={to} onChange={e => setTo(e.target.value)} maxLength={64} placeholder="Dyson, a reviewer…"/>
          </label>
        ) : null}
      </div>
      <label className="glitch-field">Text
        <textarea rows={3} value={body} onChange={e => setBody(e.target.value)} maxLength={7000} required
          placeholder="What you saw, what to try next, a question for a reviewer…"/>
        <small>Recorded as your statement, as plain text.</small>
      </label>
      <ErrorNote error={write.error} what="investigation"/>
      <button type="submit" className="btn btn-primary" disabled={write.busy || !body.trim()}>{write.busy ? 'Posting…' : `Post ${kindLabel(kind).toLowerCase()}`}</button>
    </form>
  );
}

function LinkForm({ id, events, runs, sessions, onPosted }) {
  const [run, setRun] = React.useState('');
  const [session, setSession] = React.useState('');
  const write = useWrite(onPosted);
  const linkedRuns = new Set(events.filter(e => e.kind === 'run_linked').map(e => e.data?.run_id));
  const freeRuns = (runs || []).filter(r => !linkedRuns.has(r.id));
  const conversations = sessions || [];
  return (
    <details className="glitch-disclosure glitch-ledger-linkform">
      <summary>Link a run or conversation</summary>
      <div className="glitch-ledger-post-row">
        <label className="glitch-field">Run
          <span className="glitch-inline">
            <select value={run} onChange={e => setRun(e.target.value)}>
              <option value="">Choose a run</option>
              {freeRuns.map(r => <option key={r.id} value={r.id}>{r.harness} · {r.target} · {r.id.slice(0, 8)}</option>)}
            </select>
            <button type="button" className="btn btn-sm" disabled={!run || write.busy}
              onClick={async () => { if (await write.run(() => postEvent(id, { kind: 'run_linked', data: { run_id: run } }))) setRun(''); }}>Link</button>
          </span>
        </label>
        <label className="glitch-field">Conversation
          <span className="glitch-inline">
            <select value={session} onChange={e => setSession(e.target.value)}>
              <option value="">Choose a conversation</option>
              {conversations.map(s => <option key={s.id} value={s.id}>{s.title || s.id} · {s.id.slice(0, 8)}</option>)}
            </select>
            <button type="button" className="btn btn-sm" disabled={!session || write.busy}
              onClick={async () => { if (await write.run(() => bindConversation(session, id))) setSession(''); }}>Link</button>
          </span>
        </label>
      </div>
      <small className="glitch-quiet">Only your own runs, or older ones with no user recorded, can be linked. Linking a conversation binds it to this investigation.</small>
      <ErrorNote error={write.error} what="run or conversation"/>
    </details>
  );
}

function Thread({ id, root, byId, context, attachments, version, onPosted }) {
  const { value, error } = useLoaded(() => getThread(id, root, { limit: 200 }), `${root}:${version}`);
  const [body, setBody] = React.useState('');
  const key = React.useRef(newKey());
  const write = useWrite(onPosted);
  const events = value?.events || [];
  const first = byId.get(root);
  const shown = first && !events.some(e => e.id === root) ? [first, ...events] : events;
  async function reply(event) {
    event.preventDefault();
    if (!body.trim()) return;
    if (await write.run(() => postEvent(id, { kind: 'reply', reply_to: root, body: body.trim(), idempotency_key: key.current }))) {
      setBody(''); key.current = newKey();
    }
  }
  return (
    <section className="glitch-ledger-thread" aria-label="Thread">
      <a className="glitch-back" href={investigationUrl(id, 'timeline')}><Icon name="back"/>Timeline</a>
      <ErrorNote error={error} what="thread"/>
      {!value && !error ? <p className="glitch-quiet">Loading…</p> : null}
      <ol className="glitch-ledger-timeline">
        {shown.map(e => <li key={e.id}><Entry event={e} investigation={id} context={context} attachments={attachments}/></li>)}
      </ol>
      <form className="glitch-form glitch-ledger-post" onSubmit={reply} aria-label="Reply in this thread">
        <label className="glitch-field">Reply
          <textarea rows={3} value={body} onChange={e => setBody(e.target.value)} maxLength={7000} required/>
        </label>
        <ErrorNote error={write.error} what="thread"/>
        <button type="submit" className="btn btn-primary" disabled={write.busy || !body.trim()}>{write.busy ? 'Replying…' : 'Reply'}</button>
      </form>
    </section>
  );
}

function Timeline({ id, item, events, byId, context, attachments, version, runs, sessions, onPosted }) {
  const [kind, setKind] = React.useState('all');
  if (item) return <Thread id={id} root={item} byId={byId} context={context} attachments={attachments} version={version} onPosted={onPosted}/>;
  const replies = new Map();
  for (const e of events) if (e.thread_id && e.thread_id !== e.id) replies.set(e.thread_id, (replies.get(e.thread_id) || 0) + 1);
  const kinds = [...new Set(events.map(e => e.kind))];
  const shown = [...events].reverse().filter(e => kind === 'all' || e.kind === kind);
  return (
    <div className="glitch-ledger-tl">
      <PostForm id={id} onPosted={onPosted}/>
      <LinkForm id={id} events={events} runs={runs} sessions={sessions} onPosted={onPosted}/>
      <div className="glitch-findings-bar">
        <label className="glitch-field glitch-ledger-filter">Show
          <select value={kind} onChange={e => setKind(e.target.value)}>
            <option value="all">Every entry ({events.length})</option>
            {kinds.map(k => <option key={k} value={k}>{kindLabel(k)}</option>)}
          </select>
        </label>
        <span className="glitch-quiet">Newest first</span>
      </div>
      {!shown.length ? <EmptyState glyph="⌁" title="Nothing recorded yet">Notes, linked runs and their findings appear here.</EmptyState> : (
        <ol className="glitch-ledger-timeline" aria-label="Timeline, newest first">
          {shown.map(e => (
            <li key={e.id}>
              <Entry event={e} investigation={id} context={context} attachments={attachments} replies={replies.get(e.id)}
                onThread={root => { location.hash = investigationUrl(id, 'timeline', root); }}/>
            </li>
          ))}
        </ol>
      )}
    </div>
  );
}

// ── Findings ────────────────────────────────────────────────────────────

const STATUS_OPTIONS = Object.entries(FINDING_STATUS).map(([value, [text]]) => [value, text]);

function FindingCard({ id, finding, byId, context, attachments, open, onPosted }) {
  const [status, setStatus] = React.useState(finding.status);
  const write = useWrite(onPosted);
  const ref = React.useRef(null);
  React.useEffect(() => { setStatus(finding.status); }, [finding.status]);
  React.useEffect(() => { if (open) ref.current?.scrollIntoView({ block: 'nearest' }); }, [open]);
  const [label, tone] = findingStatus(finding.status);
  const set = value => write.run(() => postEvent(id, { kind: 'finding_status', data: { finding: finding.id, status: value } }));
  const setBy = finding.status_event ? byId.get(finding.status_event) : null;
  const created = byId.get(finding.id);
  const reviews = (finding.reviews || []).map(r => byId.get(r)).filter(Boolean);
  return (
    <li ref={ref} className={`glitch-ledger-finding ${open ? 'is-open' : ''}`}>
      <header>
        <StatusBadge tone={tone}>{label}</StatusBadge>
        <h3><LedgerText text={finding.title} className="is-title"/></h3>
        <a className="glitch-ledger-finding-run" href={runUrl(finding.run_id, 'findings', finding.native_id)}>run {plain(finding.run_id).slice(0, 8)} · {plain(finding.native_id)}</a>
      </header>
      <p className="glitch-ledger-finding-meta">
        Recorded by <ActorChips actor={finding.created_by} taint={created?.taint} attachments={attachments}/> {when(finding.created_at)}.
        {' '}Status in force: <strong>{label}</strong>{setBy ? <> set by <ActorChips actor={setBy.actor} taint={setBy.taint} attachments={attachments}/> {when(setBy.at)}</> : ' (as recorded)'}.
      </p>
      <div className="glitch-ledger-finding-set">
        <label className="glitch-field">Set status
          <span className="glitch-inline">
            <select value={status} onChange={e => setStatus(e.target.value)}>
              {STATUS_OPTIONS.map(([value, text]) => <option key={value} value={value}>{text}</option>)}
            </select>
            <button type="button" className="btn btn-sm" disabled={write.busy || status === finding.status} onClick={() => set(status)}>Set</button>
          </span>
        </label>
      </div>
      <section className="glitch-ledger-proposals" aria-label="Proposals">
        <h4>Proposals, not in force ({finding.open_proposals?.length || 0})</h4>
        {finding.open_proposals?.length ? (
          <ul>
            {finding.open_proposals.map(p => {
              const event = byId.get(p.event_id);
              return (
                <li key={p.event_id}>
                  <span><strong>{findingStatus(p.status)[0]}</strong> proposed by <ActorChips actor={p.actor} taint={event?.taint} attachments={attachments}/> {when(p.at)}</span>
                  {event?.body ? <LedgerText text={event.body}/> : null}
                  <span className="glitch-inline">
                    <a className="btn btn-sm btn-ghost" href={investigationUrl(id, 'timeline', threadOf(event || { id: p.event_id }))}>Thread</a>
                    <button type="button" className="btn btn-sm" disabled={write.busy || p.status === finding.status} onClick={() => set(p.status)}>Set to {findingStatus(p.status)[0].toLowerCase()}</button>
                  </span>
                </li>
              );
            })}
          </ul>
        ) : <p className="glitch-quiet">None since the status was set.</p>}
      </section>
      <section className="glitch-ledger-reviews" aria-label="Reviews">
        <h4>Reviews ({finding.reviews?.length || 0})</h4>
        {reviews.length ? <ol className="glitch-ledger-timeline">{reviews.map(e => <li key={e.id}><Entry event={e} investigation={id} context={context} attachments={attachments}/></li>)}</ol>
          : finding.reviews?.length ? <p className="glitch-quiet">Loading the reviews…</p> : <p className="glitch-quiet">None yet.</p>}
      </section>
      {finding.evidence?.length ? (
        <p className="glitch-quiet">Evidence: {finding.evidence.map(e => <a key={e} href={investigationUrl(id, 'timeline', threadOf(byId.get(e) || { id: e }))}>#{plain(e).split(':').pop()} </a>)}</p>
      ) : null}
      <ErrorNote error={write.error} what="finding"/>
    </li>
  );
}

function Findings({ id, item, findings, error, ...rest }) {
  if (error) return <ErrorNote error={error} what="findings"/>;
  if (!findings) return <p className="glitch-quiet glitch-ledger-pad">Loading…</p>;
  if (!findings.length) return <EmptyState glyph="✓" title="No findings in this investigation">Findings arrive from linked runs, and from runs started by conversations bound to this investigation.</EmptyState>;
  return <ul className="glitch-ledger-findings">{findings.map(f => <FindingCard key={f.id} id={id} finding={f} open={item === f.id} {...rest}/>)}</ul>;
}

// ── Targets ─────────────────────────────────────────────────────────────

const TARGET_TYPES = [['site', 'Site (one hostname)'], ['domain', 'Domain'], ['repository', 'Repository (forge/owner/name)'], ['product', 'Product']];

function AddTarget({ id, onPosted }) {
  const [type, setType] = React.useState('site');
  const [value, setValue] = React.useState('');
  const [vendor, setVendor] = React.useState('');
  const write = useWrite(onPosted);
  async function submit(event) {
    event.preventDefault();
    const data = { type, value: value.trim() };
    if (type === 'product' && vendor.trim()) data.vendor = vendor.trim();
    if (await write.run(() => postEvent(id, { kind: 'target_created', data }))) { setValue(''); setVendor(''); }
  }
  return (
    <form className="glitch-form glitch-ledger-post" onSubmit={submit} aria-label="Add a target">
      <div className="glitch-ledger-post-row">
        <label className="glitch-field">Type
          <select value={type} onChange={e => setType(e.target.value)}>{TARGET_TYPES.map(([v, t]) => <option key={v} value={v}>{t}</option>)}</select>
        </label>
        {type === 'product' ? <label className="glitch-field"><span className="glitch-field-row">Vendor <em>optional</em></span><input value={vendor} onChange={e => setVendor(e.target.value)} maxLength={128}/></label> : null}
        <label className="glitch-field">Value
          <input value={value} onChange={e => setValue(e.target.value)} required maxLength={512} spellCheck="false"
            placeholder={type === 'repository' ? 'github.com/owner/name' : type === 'product' ? 'WordPress' : 'shop.example.com'}/>
        </label>
      </div>
      <ErrorNote error={write.error} what="target"/>
      <button type="submit" className="btn btn-sm" disabled={write.busy || !value.trim()}>Add target</button>
    </form>
  );
}

function LinkRowItem({ link, onPosted }) {
  const write = useWrite(onPosted);
  const decide = state => write.run(() => postEvent(link.investigation, link.link === 'alias'
    ? { kind: 'target_alias', data: { target: link.from_target, alias: link.to.value, state } }
    : { kind: 'target_relation', data: { relation: link.rel, from: link.from_target, to: link.to_target, state, ...(link.version ? { version: link.version } : {}), ...(link.run_id ? { run_id: link.run_id } : {}) } }));
  const tone = link.state === 'confirmed' ? 'ok' : link.state === 'rejected' ? 'neutral' : 'warn';
  const decidable = link.link === 'alias' || link.to_target;
  return (
    <li>
      <StatusBadge tone={tone}>{plain(link.state)}</StatusBadge>
      <LinkLine link={link}/>
      <span className="glitch-inline">
        {link.state !== 'confirmed' ? <button type="button" className="btn btn-sm" disabled={write.busy || !decidable} onClick={() => decide('confirmed')}>Confirm</button> : null}
        {link.state !== 'rejected' ? <button type="button" className="btn btn-sm btn-ghost" disabled={write.busy || !decidable} onClick={() => decide('rejected')}>Reject</button> : null}
      </span>
      <ErrorNote error={write.error} what="target"/>
    </li>
  );
}

function AddLink({ id, target, targets, onPosted }) {
  const [kind, setKind] = React.useState('uses_product');
  const [to, setTo] = React.useState('');
  const [alias, setAlias] = React.useState('');
  const [version, setVersion] = React.useState('');
  const write = useWrite(onPosted);
  const others = (targets || []).filter(t => t.id !== target.id);
  async function submit(event) {
    event.preventDefault();
    const posted = kind === 'alias'
      ? await write.run(() => postEvent(id, { kind: 'target_alias', data: { target: target.id, alias: alias.trim(), state: 'confirmed' } }))
      : await write.run(() => postEvent(id, { kind: 'target_relation', data: { relation: kind, from: target.id, to, state: 'confirmed', ...(kind === 'uses_product' && version.trim() ? { version: version.trim() } : {}) } }));
    if (posted) { setAlias(''); setVersion(''); setTo(''); }
  }
  return (
    <form className="glitch-form glitch-ledger-post" onSubmit={submit} aria-label="Add a confirmed link">
      <div className="glitch-ledger-post-row">
        <label className="glitch-field">Link
          <select value={kind} onChange={e => setKind(e.target.value)}>
            <option value="alias">Alias</option>
            {Object.entries(RELATION).map(([v, t]) => <option key={v} value={v}>{t}</option>)}
          </select>
        </label>
        {kind === 'alias' ? (
          <label className="glitch-field">Alias<input value={alias} onChange={e => setAlias(e.target.value)} required maxLength={512} spellCheck="false"/></label>
        ) : (
          <label className="glitch-field">To target
            <select value={to} onChange={e => setTo(e.target.value)} required>
              <option value="">Choose a target</option>
              {others.map(t => <option key={t.id} value={t.id}>{t.type}:{t.value}</option>)}
            </select>
          </label>
        )}
        {kind === 'uses_product' ? <label className="glitch-field"><span className="glitch-field-row">Version <em>optional</em></span><input value={version} onChange={e => setVersion(e.target.value)} maxLength={128}/></label> : null}
      </div>
      <small className="glitch-quiet">You state it, so it is recorded as confirmed. Related search follows confirmed links only.</small>
      <ErrorNote error={write.error} what="target"/>
      <button type="submit" className="btn btn-sm" disabled={write.busy || (kind === 'alias' ? !alias.trim() : !to)}>Add</button>
    </form>
  );
}

function TargetPage({ id, targetId, targets, version, onPosted }) {
  const { value: target, error } = useLoaded(() => getTarget(id, targetId), `${targetId}:${version}`);
  if (error) return <><a className="glitch-back" href={investigationUrl(id, 'targets')}><Icon name="back"/>Targets</a><ErrorNote error={error} what="target"/></>;
  if (!target) return <p className="glitch-quiet glitch-ledger-pad">Loading…</p>;
  const key = targetKey(target);
  return (
    <section className="glitch-ledger-target" aria-labelledby="target-title">
      <a className="glitch-back" href={investigationUrl(id, 'targets')}><Icon name="back"/>Targets</a>
      <h2 id="target-title"><code>{key}</code></h2>
      {target.display && target.display !== target.value ? <LedgerText text={target.display}/> : null}
      <h3 className="glitch-ledger-h3">Aliases</h3>
      {target.aliases?.length ? <ul className="glitch-links">{target.aliases.map(l => <LinkRowItem key={l.first_event} link={l} onPosted={onPosted}/>)}</ul> : <p className="glitch-quiet">None.</p>}
      <h3 className="glitch-ledger-h3">Relations</h3>
      {target.relations?.length ? <ul className="glitch-links">{target.relations.map(l => <LinkRowItem key={l.first_event} link={l} onPosted={onPosted}/>)}</ul> : <p className="glitch-quiet">None.</p>}
      <AddLink id={id} target={target} targets={targets} onPosted={onPosted}/>
      <h3 className="glitch-ledger-h3">Across your investigations</h3>
      <SearchResults params={{ target: key }}/>
    </section>
  );
}

function Targets({ id, item, targets, error, version, onPosted }) {
  if (item) return <TargetPage id={id} targetId={item} targets={targets} version={version} onPosted={onPosted}/>;
  return (
    <div className="glitch-ledger-tl">
      <ErrorNote error={error} what="targets"/>
      {!targets && !error ? <p className="glitch-quiet">Loading…</p> : targets?.length ? (
        <ul className="glitch-rows glitch-ledger-rows">
          {targets.map(t => {
            const proposed = [...(t.aliases || []), ...(t.relations || [])].filter(l => l.state === 'proposed').length;
            return (
              <li key={t.id}>
                <a href={investigationUrl(id, 'targets', t.id)}>
                  <span className="glitch-row-text">
                    <strong className="glitch-mono">{t.type}:{t.value}</strong>
                    <small>
                      {t.display && t.display !== t.value ? <span>{plain(t.display)}</span> : null}
                      <span>{t.aliases?.length || 0} alias(es)</span><span>{t.relations?.length || 0} relation(s)</span>
                      {proposed ? <span className="tone-warn">{proposed} proposed</span> : null}
                    </small>
                  </span>
                </a>
              </li>
            );
          })}
        </ul>
      ) : <p className="glitch-quiet">No targets yet. Linked runs seed them; you can add one.</p>}
      <AddTarget id={id} onPosted={onPosted}/>
    </div>
  );
}

// ── Capture, mirror and gate ────────────────────────────────────────────

function StatusView({ id, investigation, events, ledger, onDeleted }) {
  const [confirming, setConfirming] = React.useState(null);
  const write = useWrite();
  const coverage = captureCoverage(events);
  const mirror = mirrorLine(investigation.mirror);
  const gate = gateLine(ledger.status);
  const integrity = investigation.integrity || {};
  async function confirm() {
    if (confirming === 'override') { if (await write.run(() => overrideGate())) ledger.refresh(); }
    else if (await write.run(() => deleteInvestigation(id))) { reloadInvestigations(); onDeleted(); }
    setConfirming(null);
  }
  return (
    <div className="glitch-ledger-status">
      <section aria-labelledby="st-gate">
        <h3 id="st-gate" className="glitch-ledger-h3">Gate</h3>
        {ledger.error ? <ErrorNote error={ledger.error} what="board"/> : <p>{ledger.status ? gate.text : 'Loading…'}</p>}
        {ledger.status?.override?.allowed ? (
          <p>The restore signal has not arrived after 10 minutes. <button type="button" className="btn btn-sm" onClick={() => setConfirming('override')}>Open the board without it</button></p>
        ) : null}
      </section>
      <section aria-labelledby="st-mirror">
        <h3 id="st-mirror" className="glitch-ledger-h3">Mirror</h3>
        <p className={mirror.known ? '' : 'tone-warn'}>{mirror.text}{mirror.known && mirror.behind ? ` · ${mirror.behind} event(s) not yet in Swarm's copy` : ''}.</p>
        <p className="glitch-quiet">Events accepted after the last mirrored one can be lost if this VM is lost.</p>
        {investigation.mirror?.not_durable?.length ? (
          <ul className="glitch-gaps">{investigation.mirror.not_durable.map((p, i) => <li key={i}>Not in the durable copy: <code>{plain(p)}</code></li>)}</ul>
        ) : null}
      </section>
      <section aria-labelledby="st-integrity">
        <h3 id="st-integrity" className="glitch-ledger-h3">History</h3>
        <p>Epoch {investigation.epoch} · {investigation.last_seq} events · {Math.round((investigation.bytes || 0) / 1024)} KiB{ledger.status?.investigation_quota ? ` of ${Math.round(ledger.status.investigation_quota / 1048576)} MiB` : ''}</p>
        {integrity.orphans?.length ? (
          <ul className="glitch-gaps">{integrity.orphans.map((o, i) => <li key={i} className="tone-warn">Orphaned, outside the verified history: <code>{plain(o.segment)}</code>, {o.lines} line(s), #{o.first_seq}–#{o.last_seq} of epoch {o.epoch}</li>)}</ul>
        ) : null}
        {integrity.torn?.length ? <ul className="glitch-gaps">{integrity.torn.map((t, i) => <li key={i}>Ends in a partial line (ignored): <code>{plain(t)}</code></li>)}</ul> : null}
        {integrity.refused?.length ? <ul className="glitch-gaps">{integrity.refused.map((r, i) => <li key={i} className="tone-warn">Diverged, not in the durable copy: <code>{plain(r)}</code></li>)}</ul> : null}
        {!integrity.orphans?.length && !integrity.torn?.length && !integrity.refused?.length ? <p className="glitch-quiet">The chain verifies; no orphaned, torn or diverged segments.</p> : null}
      </section>
      <section aria-labelledby="st-capture">
        <h3 id="st-capture" className="glitch-ledger-h3">Capture coverage</h3>
        {coverage.sources.length ? (
          <ul className="glitch-gaps">{coverage.sources.map(s => <li key={s.source}><code>{s.source}</code>: {s.calls} tool call(s) recorded{s.withheld ? `, ${s.withheld} with content withheld` : ''}</li>)}</ul>
        ) : <p className="glitch-quiet">No tool calls recorded yet.</p>}
        {coverage.gaps.length ? (
          <ul className="glitch-gaps">{coverage.gaps.map(g => <li key={g.id} className="tone-warn">Capture gap{g.data?.source ? ` (${plain(g.data.source)})` : ''}: {plain(g.data?.reason)} · {when(g.at)}</li>)}</ul>
        ) : <p className="glitch-quiet">No capture gaps recorded.</p>}
      </section>
      <section aria-labelledby="st-delete">
        <h3 id="st-delete" className="glitch-ledger-h3">Delete</h3>
        <p className="glitch-quiet">Removes this investigation from every view at once, and its files once Swarm holds the deletion. It cannot be undone.</p>
        <button type="button" className="btn btn-ghost-danger" onClick={() => setConfirming('delete')}>Delete investigation</button>
      </section>
      <ErrorNote error={write.error} what="investigation"/>
      {confirming ? (
        <ConfirmModal title={confirming === 'delete' ? 'Delete this investigation?' : 'Open the board without a restore signal?'}
          confirmLabel={confirming === 'delete' ? 'Delete' : 'Open the board'} cancelLabel="Cancel" busy={write.busy}
          onConfirm={confirm} onCancel={() => setConfirming(null)}>
          {confirming === 'delete'
            ? 'Every event, finding and target in it goes. Swarm keeps no history, so this cannot be undone.'
            : 'The board has not been told that a restore finished. Opening it now may write over a partly restored history. Your choice is recorded in the recovery event.'}
        </ConfirmModal>
      ) : null}
    </div>
  );
}

// ── The page ────────────────────────────────────────────────────────────

export function InvestigationPage({ id, tab, item, runs, sessions }) {
  const { investigation, events, version, error } = useInvestigation(id);
  const ledger = useLedgerStatus();
  const findings = useLoaded(() => listFindings(id), `${id}:${version}`);
  const targets = useLoaded(() => listTargets(id), `${id}:${version}`);
  const attachments = useLoaded(() => ledgerAttachments(id), `${id}:${version}`);
  const requests = useRunRequests(id, version);
  const [attaching, setAttaching] = React.useState(false);
  const byId = React.useMemo(() => new Map(events.map(e => [e.id, e])), [events]);
  const tasks = React.useMemo(() => events.filter(e => e.kind === 'task_created'), [events]);
  const context = React.useMemo(() => ({ targets: targets.value || [], findings: findings.value || [], tasks }), [targets.value, findings.value, tasks]);
  const current = TABS[tab] ? tab : 'timeline';
  const onPosted = React.useCallback(() => { findings.reload(); targets.reload(); }, [findings.reload, targets.reload]);

  if (ledger.local) return <LocalNotice/>;
  if (error) {
    return (
      <div className="glitch-ledger-page">
        <a className="glitch-back" href={BOARD_URL}><Icon name="back"/>Board</a>
        {error.status === 404 ? <div className="glitch-card"><EmptyState glyph="⌁" title="No such investigation, or it is not yours">It may have been deleted. <a href={BOARD_URL}>See the Board</a>.</EmptyState></div>
          : <ErrorNote error={error} what="investigation"/>}
      </div>
    );
  }
  if (!investigation) return <div className="glitch-card glitch-empty"><EmptyState glyph="⌁" title="Loading…"/></div>;
  const mirror = mirrorLine(investigation.mirror);
  const counts = { timeline: events.length, findings: findings.value?.length, targets: targets.value?.length, requests: requests.pending || undefined };
  const live = (attachments.value || []).filter(a => a.live).length;

  return (
    <div className="glitch-ledger-page">
      <a className="glitch-back" href={BOARD_URL}><Icon name="back"/>Board</a>
      <div className="glitch-card glitch-ledger-card">
        <header className="glitch-run-head">
          <div className="glitch-run-title">
            <div className="glitch-run-meta">
              <span>Investigation</span>
              <span>{investigation.last_seq} events</span>
              <span>epoch {investigation.epoch}</span>
              <code title={investigation.id}>{investigation.id.slice(0, 8)}</code>
            </div>
            <h2>{plain(investigation.title)}</h2>
            {investigation.target_description ? <LedgerText text={investigation.target_description} className="glitch-ledger-desc"/> : null}
            <p>
              {investigation.program ? <span>Program: {plain(investigation.program)}</span> : null}
              <span>Started {when(investigation.created_at)}</span>
              <span className={mirror.known ? '' : 'tone-warn'}>{mirror.text}</span>
            </p>
          </div>
          <div className="glitch-run-actions">
            <a className="btn" href={`#/cyber/companion?investigation=${id}`}>Companion</a>
            <button type="button" className="btn" onClick={() => setAttaching(true)}>Reviewers{live ? ` · ${live}` : ''}</button>
          </div>
        </header>
        <GateBanner status={ledger.status}/>
        <nav className="glitch-tabs" aria-label="Investigation">
          {Object.entries(TABS).map(([t, text]) => (
            <a key={t} href={investigationUrl(id, t)} className={`glitch-tab-link ${current === t ? 'active' : ''}`} aria-current={current === t ? 'page' : undefined}>
              {text}{counts[t] !== undefined ? <span className="glitch-tab-count">{counts[t]}</span> : null}
            </a>
          ))}
        </nav>
        <div className="glitch-tab-body glitch-ledger-body">
          {current === 'timeline' ? <Timeline id={id} item={item} events={events} byId={byId} context={context} attachments={attachments.value || []}
              version={version} runs={runs} sessions={sessions} onPosted={onPosted}/>
            : current === 'findings' ? <Findings id={id} item={item} findings={findings.value} error={findings.error} byId={byId} context={context}
              attachments={attachments.value || []} onPosted={onPosted}/>
            : current === 'targets' ? <Targets id={id} item={item} targets={targets.value} error={targets.error} version={version} onPosted={onPosted}/>
            : current === 'requests' ? <RunRequests id={id} loaded={requests}/>
            : <StatusView id={id} investigation={investigation} events={events} ledger={ledger} onDeleted={() => { location.hash = BOARD_URL; }}/>}
        </div>
      </div>
      {attaching ? <AttachmentsDialog investigation={id} recorded={attachments.value} onClose={() => setAttaching(false)} onChanged={attachments.reload}/> : null}
    </div>
  );
}
