import React from 'react';
import { EmptyState, PageHeader } from 'dyson-common-ui';
import { Icon } from '../runs/RunViews.jsx';
import { createInvestigation } from './api.js';
import { ErrorNote, LocalNotice, when } from './Entry.jsx';
import { useInvestigations, useLedgerStatus } from './hooks.js';
import { gateLine, investigationUrl, parseSearch, plain, searchUrl } from './model.js';

// `#/cyber/board`: the Board, the operator's investigations, a new one, and
// the way into target search across all of them.

export function SearchBox({ initial = '', label = 'Search the Board' }) {
  const [q, setQ] = React.useState(initial);
  return (
    <form className="glitch-ledger-search" role="search" onSubmit={e => { e.preventDefault(); if (q.trim()) location.hash = searchUrl(parseSearch(q)); }}>
      <label className="glitch-search">
        <Icon name="search"/>
        <input type="search" value={q} onChange={e => setQ(e.target.value)} aria-label={label}
          placeholder="A site, domain, owner/repo or product · word* for a prefix" spellCheck="false"/>
      </label>
      <button type="submit" className="btn btn-sm" disabled={!q.trim()}>Search</button>
    </form>
  );
}

export function GateBanner({ status }) {
  if (!status) return null;
  const gate = gateLine(status);
  if (gate.writable && !status.ledger_full && !status.ledger_nearly_full) return null;
  return (
    <p className="glitch-ledger-banner tone-warn" role="status">
      {!gate.writable ? <>{gate.text}. Reading works; nothing new is written until the gate opens.</>
        : status.ledger_full ? 'The board is full. Nothing new can be written.'
        : 'The board is nearly full.'}
    </p>
  );
}

function CreateForm({ onCreated }) {
  const [title, setTitle] = React.useState('');
  const [target, setTarget] = React.useState('');
  const [program, setProgram] = React.useState('');
  const [busy, setBusy] = React.useState(false);
  const [error, setError] = React.useState(null);
  async function submit(event) {
    event.preventDefault();
    if (busy || !title.trim()) return;
    setBusy(true); setError(null);
    try {
      const created = await createInvestigation({ title, target_description: target, program });
      setTitle(''); setTarget(''); setProgram('');
      onCreated(created);
    } catch (err) { setError(err); }
    finally { setBusy(false); }
  }
  return (
    <form className="glitch-form" onSubmit={submit} aria-labelledby="ledger-new">
      <h2 id="ledger-new" className="glitch-ledger-h2">New investigation</h2>
      <label className="glitch-field">Title
        <input value={title} onChange={e => setTitle(e.target.value)} required maxLength={256} placeholder="Shop checkout review"/>
      </label>
      <label className="glitch-field"><span className="glitch-field-row">Target <em>optional</em></span>
        <textarea rows={2} value={target} onChange={e => setTarget(e.target.value)} maxLength={2048}
          placeholder="shop.example.com and its API"/>
        <small>A description for you. Targets themselves are recorded from runs, or added on the investigation.</small>
      </label>
      <label className="glitch-field"><span className="glitch-field-row">Program <em>optional</em></span>
        <input value={program} onChange={e => setProgram(e.target.value)} maxLength={256} placeholder="Bug bounty program or engagement reference"/>
      </label>
      <ErrorNote error={error} what="investigation"/>
      <button type="submit" className="btn btn-primary glitch-start" disabled={busy || !title.trim()}>{busy ? 'Creating…' : 'Create investigation'}</button>
    </form>
  );
}

export function InvestigationsPage() {
  const { list, error, local, reload } = useInvestigations();
  const ledger = useLedgerStatus();
  React.useEffect(() => { reload(); }, [reload]);
  if (local || ledger.local) return <LocalNotice/>;
  return (
    <div className="glitch-ledger-page">
      <PageHeader eyebrow="Cyber" title="Board"
        description="One investigation per piece of work: shared notes, tasks, findings, targets and tool calls, written by you, Dyson, the tools and any agent you attach. Only you see your Board."/>
      <GateBanner status={ledger.status}/>
      {ledger.error && !ledger.local ? <ErrorNote error={ledger.error} what="board"/> : null}
      <SearchBox/>
      <div className="glitch-ledger-split">
        <section className="glitch-card glitch-ledger-list" aria-label="Your investigations">
          <ErrorNote error={error} what="investigation list"/>
          {!list && !error ? <p className="glitch-quiet glitch-ledger-pad">Loading…</p>
            : list && !list.length ? <EmptyState glyph="⌁" title="No investigations yet">Create one to collect runs, conversations, notes and findings about a target.</EmptyState>
            : (
              <ul className="glitch-rows glitch-ledger-rows">
                {[...(list || [])].reverse().map(i => (
                  <li key={i.id}>
                    <a href={investigationUrl(i.id)}>
                      <span className="glitch-row-text">
                        <strong>{plain(i.title)}</strong>
                        {i.target_description ? <span className="glitch-ledger-desc">{plain(i.target_description)}</span> : null}
                        <small>
                          {i.program ? <span>{plain(i.program)}</span> : null}
                          <span>{i.last_seq} event{i.last_seq === 1 ? '' : 's'}</span>
                          <span>Started {when(i.created_at)}</span>
                          {i.integrity?.orphans?.length || i.integrity?.refused?.length ? <span className="tone-warn">integrity issues</span> : null}
                        </small>
                      </span>
                    </a>
                  </li>
                ))}
              </ul>
            )}
        </section>
        <section className="glitch-card glitch-ledger-new">
          <CreateForm onCreated={created => { reload(); location.hash = investigationUrl(created.id); }}/>
        </section>
      </div>
    </div>
  );
}
