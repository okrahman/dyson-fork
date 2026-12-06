import React from 'react';
import { EmptyState, StatusBadge } from 'dyson-common-ui';
import { companionState } from '../ledger/api.js';
import { useInvestigations, useInvestigationChoice } from '../ledger/hooks.js';
import {
  ATTACHMENT, attachmentState, currentCompanion, frameUrl, isInvestigationId, manageLink, openUrl, roleLabel, runtimeLabel,
} from './model.js';

// `#/cyber/companion[?investigation=<id>]`: the companion agent Swarm runs
// for this Cyber VM, in its own microVM on its own address. State comes from
// Swarm's read-only GET /_swarm/companion/v1.

const POLL_MS = 10000;

function useCompanion() {
  const [state, setState] = React.useState({ answer: null, error: null, loaded: false });
  React.useEffect(() => {
    let live = true;
    const load = () => companionState()
      .then(answer => live && setState({ answer, error: null, loaded: true }))
      .catch(error => live && setState(s => ({ answer: s.answer, error, loaded: true })));
    load();
    const timer = setInterval(() => { if (!document.hidden) load(); }, POLL_MS);
    const onVisible = () => { if (!document.hidden) load(); };
    document.addEventListener('visibilitychange', onVisible);
    return () => { live = false; clearInterval(timer); document.removeEventListener('visibilitychange', onVisible); };
  }, []);
  return state;
}

const yesNo = value => (value ? 'on' : 'off');

function Strip({ companion, own, manage, titles }) {
  const state = attachmentState(companion);
  const [text, tone] = ATTACHMENT[state];
  const attachment = companion.attachment;
  const investigation = attachment?.investigation_id;
  return (
    <div className="glitch-companion-bar">
      <span className="glitch-companion-name">
        <strong>{runtimeLabel(companion.runtime)}</strong>
        <span className="glitch-companion-vm">separate VM</span>
      </span>
      <span className="glitch-companion-facts">
        <span>Status: {String(companion.status || 'unknown')}</span>
        <StatusBadge tone={tone}>{text}</StatusBadge>
        {attachment ? <span>Role: {roleLabel(attachment.role)}</span> : null}
        {attachment ? <span>Evidence: {yesNo(attachment.evidence)}</span> : null}
        {investigation ? <span title={investigation}>Investigation: {titles.get(investigation) || String(investigation).slice(0, 8)}</span> : null}
      </span>
      <span className="glitch-companion-links">
        {own ? <a href={own} target="_blank" rel="noopener noreferrer">Open in its own tab ↗</a> : null}
        {manage ? <a href={manage} target="_blank" rel="noopener noreferrer">Manage in Swarm ↗</a> : null}
      </span>
    </div>
  );
}

function Setup({ manage, investigation, setInvestigation, list, failed }) {
  return (
    <div className="glitch-card glitch-companion-setup">
      <EmptyState glyph="⌁" title="No companion for this VM">
        A companion is a Claude Code or Codex agent on your own plan, in its own VM next to this one. It works one
        investigation on the Board: it reads it, claims tasks, reviews findings, writes notes and proposes runs for you to approve. It never runs tools here.
      </EmptyState>
      {failed ? <p className="glitch-quiet" role="status">Swarm did not say whether this VM has a companion. You can still set one up in Swarm.</p> : null}
      {list.length ? (
        <label className="glitch-field glitch-companion-pick" htmlFor="companion-investigation">Investigation to share
          <select id="companion-investigation" value={investigation} onChange={e => setInvestigation(e.target.value)}>
            <option value="">Choose in Swarm</option>
            {list.map(i => <option key={i.id} value={i.id}>{i.title}</option>)}
          </select>
          <small>Only its ID goes to Swarm. You choose the agent, its role and whether it reads evidence there.</small>
        </label>
      ) : null}
      {manage ? (
        <p><a className="btn btn-primary" href={manage} target="_blank" rel="noopener noreferrer">Set up a companion in Swarm ↗</a></p>
      ) : <p className="glitch-quiet">Open Swarm and choose this VM to set up a companion.</p>}
      <p className="glitch-quiet">Swarm opens in a new tab. Creating, re-attaching and removing a companion all happen there, never in this VM.</p>
    </div>
  );
}

export function CompanionPage({ params }) {
  const { answer, error, loaded } = useCompanion();
  const { list } = useInvestigations();
  const choice = useInvestigationChoice();
  const asked = params?.get('investigation') || '';
  const [picked, setPicked] = React.useState(isInvestigationId(asked) ? asked : null);
  const investigation = picked ?? choice.value;
  const titles = React.useMemo(() => new Map((list || []).map(i => [i.id, i.title])), [list]);
  const host = location.host;
  const manageUrl = answer?.manage_url;
  const manage = manageLink({ manageUrl, host, investigation });
  const companion = currentCompanion(answer);
  const frame = companion ? frameUrl(companion.view_url, { manageUrl, host }) : null;
  const own = companion ? openUrl(companion.url, { manageUrl, host }) : null;

  if (!loaded) return <div className="glitch-card glitch-empty"><EmptyState glyph="⌁" title="Loading…"/></div>;
  if (!companion) {
    return <Setup manage={manage} investigation={investigation} setInvestigation={setPicked} list={list || []} failed={Boolean(error)}/>;
  }
  return (
    <section className="glitch-companion" aria-label="Companion">
      <Strip companion={companion} own={own} manage={manage} titles={titles}/>
      {frame ? (
        <>
          <p className="glitch-companion-readonly" role="note">
            <strong>Read-only view.</strong> To type to the companion, use <em>Open in its own tab</em>.
          </p>
          <iframe className="glitch-companion-frame" key={frame} src={frame} title={`${runtimeLabel(companion.runtime)} companion, read-only view`}
            referrerPolicy="origin" sandbox="allow-scripts allow-same-origin"/>
        </>
      ) : (
        <div className="glitch-companion-refused" role="note">
          <p>No view of the companion here. Use <em>Open in its own tab</em> to see it and type to it.</p>
        </div>
      )}
      {error ? <p className="glitch-companion-note" role="status">Swarm did not answer the last check; this may be out of date.</p> : null}
      <p className="glitch-companion-note">
        All typing, including signing in to your plan, happens in the companion's own tab. Never paste a sign-in code into anything shown here.
      </p>
    </section>
  );
}
