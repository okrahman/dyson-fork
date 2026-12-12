import React from 'react';
import { EmptyState, Modal } from 'dyson-common-ui';
import { runUrl } from '../runs/RunViews.jsx';
import { nativeToolCall } from './api.js';
import { actorOf, describeError, eventSummary, investigationUrl, kindLabel, plain, taintOf, threadOf, when } from './model.js';

// One Board entry and the small pieces every Board page shares. All
// Board text is rendered as React text children: never Markdown, never
// HTML, and no URL in it becomes a link. The only links built here are to
// runs and investigations by their checked 32-hex IDs.

const ID = /^[0-9a-f]{32}$/;

/** Ledger text as plain, wrapped text. */
export function LedgerText({ text, className = '' }) {
  const value = plain(text);
  if (!value) return null;
  return <p className={`glitch-ledger-text ${className}`.trim()}>{value}</p>;
}

/** Who wrote an entry and its taint, as two distinct chips. */
export function ActorChips({ actor, taint, attachments }) {
  const who = actorOf(actor, attachments);
  const trust = taintOf(taint);
  return (
    <span className="glitch-ledger-chips">
      <span className={`glitch-actor is-${who.kind}`} title={who.by ? `Attached by ${who.by}` : undefined}>
        <span className="glitch-actor-kind">{who.label}</span>
        {who.detail ? <span className="glitch-actor-detail">{who.detail}</span> : null}
        {who.declared ? <em className="glitch-declared" title="The label given when the agent was attached; nothing verified it">declared, not verified</em> : null}
      </span>
      {taint ? <span className={`glitch-taint is-${trust.kind}`}>{trust.label}</span> : null}
    </span>
  );
}

/** An error as an inline message (never a dump). */
export function ErrorNote({ error, what, className = '' }) {
  if (!error) return null;
  const { tone, text } = describeError(error, what);
  return <p className={`glitch-ledger-error tone-${tone} ${className}`.trim()} role="alert">{text}</p>;
}

/** What a page that is not the operator's sees instead of the Board. */
export function LocalNotice() {
  return (
    <div className="glitch-card glitch-ledger-local">
      <EmptyState glyph="⌁" title="The Board needs Swarm sign-in">
        The Board is available only when you open Dyson Cyber through its Swarm address, signed in as
        yourself. Inside the VM (a terminal, a tool, or a page served to the VM itself) it is not offered, because
        nothing there says which user you are.
      </EmptyState>
    </div>
  );
}

export { when };

/** A ref as a link when it names a run or investigation, else plain text. */
function RefItem({ reference, investigation }) {
  const id = plain(reference.id);
  if (reference.kind === 'run' && ID.test(id)) return <a href={runUrl(id)}>run {id.slice(0, 8)}</a>;
  if (reference.kind === 'session' && ID.test(id)) return <span>session {id.slice(0, 8)}</span>;
  if (reference.kind === 'investigation' && ID.test(id)) return <a href={investigationUrl(id)}>investigation {id.slice(0, 8)}</a>;
  if ((reference.kind === 'event' || reference.kind === 'finding') && investigation) {
    return <a href={investigationUrl(investigation, 'timeline', id)}>{reference.kind} #{id.split(':').pop()}</a>;
  }
  const extra = ['name', 'version', 'branch', 'commit'].filter(k => reference[k]).map(k => `${k} ${plain(reference[k])}`);
  return <span>{plain(reference.kind)} {id.split(':').pop()}{extra.length ? ` (${extra.join(', ')})` : ''}</span>;
}

/** A tool call's native record (the native route), as plain text. */
export function NativeRecord({ investigation, event, onClose }) {
  const [state, setState] = React.useState({ text: null, error: null });
  React.useEffect(() => {
    let live = true;
    nativeToolCall(investigation, event.id)
      .then(text => live && setState({ text: plain(text), error: null }))
      .catch(error => live && setState({ text: null, error }));
    return () => { live = false; };
  }, [investigation, event.id]);
  const gone = state.error?.status === 404 && state.error.message === 'source not on this VM';
  return (
    <Modal label="Native tool-call record" className="modal cyber-scope glitch-compose glitch-native" scrimClassName="modal-scrim glitch-compose-scrim" onClose={onClose}>
      <div className="glitch-compose-head">
        <h2>{plain(event.data?.source)} · {plain(event.data?.tool)}</h2>
        <button type="button" className="btn btn-sm btn-ghost" aria-label="Close" onClick={onClose}>×</button>
      </div>
      <div className="glitch-native-body">
        {state.text === null && !state.error ? <p className="glitch-quiet">Loading…</p> : null}
        {gone ? (
          <p className="glitch-ledger-error tone-neutral" role="status">
            The source is not on this VM (it was replaced since the call).
            {state.error.body?.mirror_path ? <> Swarm's mirror may hold it at <code>{plain(state.error.body.mirror_path)}</code>.</> : ' No mirrored copy is known.'}
          </p>
        ) : state.error?.status === 404 && state.error.message !== 'Not found'
          ? <p className="glitch-ledger-error tone-neutral" role="status">{plain(state.error.message)}.</p>
          : <ErrorNote error={state.error} what="tool call"/>}
        {state.text !== null ? <pre tabIndex={0} aria-label="Native record, plain text">{state.text}</pre> : null}
        <small className="glitch-quiet">Read-only, from the tool's own history, as plain text. It may hold text a target chose.</small>
      </div>
    </Modal>
  );
}

/** One event: its kind, who wrote it and its taint, what it records, its
 * body and refs. `onThread` opens its thread; `actions` adds controls. */
export function Entry({ event, investigation, context, attachments, onThread, actions, replies }) {
  const [native, setNative] = React.useState(false);
  const summary = eventSummary(event, context);
  const tool = event.kind === 'tool_call';
  return (
    <article className={`glitch-entry kind-${event.kind}`} aria-label={`${kindLabel(event.kind)} #${event.seq}`}>
      <header className="glitch-entry-head">
        <span className="glitch-entry-kind">{kindLabel(event.kind)}</span>
        <ActorChips actor={event.actor} taint={event.taint} attachments={attachments}/>
        <span className="glitch-entry-when" title={plain(event.at)}>{when(event.at)}</span>
        <code className="glitch-entry-seq" title={plain(event.id)}>#{event.seq}</code>
      </header>
      {summary ? <p className="glitch-entry-summary">{summary}</p> : null}
      {event.kind !== 'run_request' ? <LedgerText text={event.body}/> : plain(event.body)
        ? <pre className="glitch-runreq-instruction" tabIndex={0} aria-label="Instruction, plain text, complete">{plain(event.body)}</pre>
        : <p className="glitch-quiet">No instruction.</p>}
      {tool && event.data?.result_excerpt ? (
        <details className="glitch-disclosure glitch-entry-excerpt">
          <summary>Result excerpt{event.data.result_size ? ` · ${event.data.result_size} bytes` : ''}</summary>
          <pre>{plain(event.data.result_excerpt)}</pre>
        </details>
      ) : null}
      {tool && event.data?.withheld_reason ? <p className="glitch-entry-summary">Withheld: {plain(event.data.withheld_reason)}</p> : null}
      {event.refs?.length ? (
        <ul className="glitch-entry-refs" aria-label="References">
          {event.refs.map((r, i) => <li key={i}><RefItem reference={r} investigation={investigation}/></li>)}
        </ul>
      ) : null}
      <footer className="glitch-entry-foot">
        {onThread ? (
          <button type="button" className="btn btn-sm btn-ghost" onClick={() => onThread(threadOf(event))}>
            {threadOf(event) !== event.id ? 'Open thread' : replies ? `Thread · ${replies}` : 'Reply'}
          </button>
        ) : null}
        {event.kind === 'run_request' && investigation ? <a className="btn btn-sm btn-ghost" href={investigationUrl(investigation, 'requests')}>Review request</a> : null}
        {tool && investigation ? <button type="button" className="btn btn-sm btn-ghost" onClick={() => setNative(true)}>Native record</button> : null}
        {actions}
      </footer>
      {native ? <NativeRecord investigation={investigation} event={event} onClose={() => setNative(false)}/> : null}
    </article>
  );
}
