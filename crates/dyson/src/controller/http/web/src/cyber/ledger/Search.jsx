import React from 'react';
import { EmptyState, PageHeader } from 'dyson-common-ui';
import { Icon } from '../runs/RunViews.jsx';
import { searchLedger } from './api.js';
import { Entry, ErrorNote, LocalNotice } from './Entry.jsx';
import { SearchBox } from './Investigations.jsx';
import { useInvestigations, useLoaded } from './hooks.js';
import { BOARD_URL, RELATION, investigationUrl, pathSteps, plain, proposerLabel, searchSections, searchUrl, targetKey, targetUrl, threadOf, versionNote } from './model.js';

const title = (titles, id) => plain(titles.get(id)) || plain(id).slice(0, 8);

function Hit({ hit, titles, unlinked }) {
  const event = hit.event;
  const tag = hit.tag ? ['version', 'branch', 'commit'].filter(k => hit.tag[k]).map(k => `${k} ${plain(hit.tag[k])}`).join(' · ') : '';
  return (
    <li className="glitch-hit">
      <p className="glitch-hit-where">
        {unlinked ? <span className="glitch-unlinked">unlinked</span> : null}
        <a href={investigationUrl(hit.investigation, 'timeline', threadOf(event))}>{title(titles, hit.investigation)}</a>
        {tag ? <span>{tag}</span> : null}
      </p>
      <Entry event={event} investigation={hit.investigation}/>
    </li>
  );
}

function Related({ related, titles }) {
  const steps = pathSteps(related);
  return (
    <li className="glitch-hit">
      <ol className="glitch-path" aria-label="Confirmed path">
        {steps.map((step, i) => (
          <li key={i}>
            <code>{step.from}</code> <span className="glitch-path-rel">{step.relation}</span> <code>{step.to}</code>
            {step.version ? <span> {step.version}</span> : null}
            <small> · confirmed by <a href={investigationUrl(step.investigation, 'timeline', step.confirmedBy)}>#{step.confirmedBy.split(':').pop()}</a> in {title(titles, step.investigation)}</small>
          </li>
        ))}
      </ol>
      <p className={`glitch-hit-version ${related.version_matched ? '' : 'tone-warn'}`}>{versionNote(related)}</p>
      <ul className="glitch-hits"><Hit hit={related.hit} titles={titles}/></ul>
    </li>
  );
}

export function LinkLine({ link, titles }) {
  const rel = link.link === 'alias' ? 'alias of' : RELATION[link.rel] || plain(link.rel);
  return (
    <span className="glitch-link-line">
      <code>{targetKey(link.from)}</code> <span className="glitch-path-rel">{rel}</span> <code>{targetKey(link.to)}</code>
      {link.version ? <span> {plain(link.version)}</span> : null}
      <small> · proposed by {proposerLabel(link.proposer)}{titles ? <> in {title(titles, link.investigation)}</> : null}</small>
    </span>
  );
}

function Group({ group, children, count }) {
  return (
    <section className={`glitch-group is-${group.id}`} aria-labelledby={`group-${group.key}-${group.id}`}>
      <header>
        <h3 id={`group-${group.key}-${group.id}`}>{group.label} <span className="glitch-tab-count">{count}</span></h3>
        <p>{group.note}</p>
      </header>
      {count ? children : <p className="glitch-quiet">None.</p>}
    </section>
  );
}

function Coverage({ coverage, titles }) {
  if (!coverage) return null;
  return (
    <section className="glitch-coverage" aria-label="What was searched">
      <h3>What was searched</h3>
      <p className="glitch-quiet">Nothing matched. This is what the search could see, so a gap is not mistaken for a clean target.</p>
      {coverage.length ? (
        <ul>
          {coverage.map(c => (
            <li key={c.investigation}>
              <a href={investigationUrl(c.investigation)}>{title(titles, c.investigation)}</a>
              <span> · {c.indexed_events} of {c.last_seq} events indexed</span>
              {c.orphaned_lines ? <span className="tone-warn"> · {c.orphaned_lines} orphaned line(s) outside the history</span> : null}
              {c.torn_segments?.length ? <span className="tone-warn"> · {c.torn_segments.length} torn segment(s)</span> : null}
              {c.capture_gaps?.length ? (
                <ul className="glitch-gaps">{c.capture_gaps.map((gap, i) => <li key={i}>Capture gap: {plain(gap)}</li>)}</ul>
              ) : <span> · no capture gaps recorded</span>}
            </li>
          ))}
        </ul>
      ) : <p className="glitch-quiet">You have no investigations to search.</p>}
    </section>
  );
}

export function SearchResults({ params }) {
  const { list } = useInvestigations();
  const titles = React.useMemo(() => new Map((list || []).map(i => [i.id, i.title])), [list]);
  const key = JSON.stringify(params);
  const { value, error } = useLoaded(() => searchLedger(params), key);
  if (error) return error.status === 404 ? <LocalNotice/> : <ErrorNote error={error} what="search"/>;
  if (!value) return <p className="glitch-quiet">Searching…</p>;
  const result = searchSections(value);
  return (
    <div className="glitch-results">
      {result.resolved.length ? result.resolved.map(entry => (
        <section key={entry.key} className="glitch-card glitch-resolved" aria-label={`Results for ${entry.key}`}>
          <header className="glitch-resolved-head">
            <h2><code>{entry.key}</code></h2>
            <p>
              {entry.targets.map(t => (
                <a key={`${t.investigation}-${t.id}`} href={targetUrl(t.investigation, t.id)}>{plain(t.display) || targetKey(t.key)} in {title(titles, t.investigation)}</a>
              ))}
            </p>
          </header>
          {entry.groups.map(group => (
            <Group key={group.id} group={{ ...group, key: entry.key }} count={group.hits.length}>
              {group.id === 'direct' ? (
                <ul className="glitch-hits">{group.hits.map(hit => <Hit key={hit.event.id} hit={hit} titles={titles}/>)}</ul>
              ) : group.id === 'related' ? (
                <ul className="glitch-hits">{group.hits.map((hit, i) => <Related key={`${hit.hit.event.id}-${i}`} related={hit} titles={titles}/>)}</ul>
              ) : (
                <ul className="glitch-links">{group.hits.map((link, i) => (
                  <li key={`${link.first_event}-${i}`}>
                    <LinkLine link={link} titles={titles}/>
                    {link.from_target ? <a className="glitch-link-open" href={targetUrl(link.investigation, link.from_target)}>Review</a> : null}
                  </li>
                ))}</ul>
              )}
              {group.next ? <p className="glitch-quiet">More results exist than shown. Narrow the search to see them.</p> : null}
              {group.more ? <p className="glitch-quiet">{group.more} more related result(s) not shown.</p> : null}
            </Group>
          ))}
          {entry.sameDomain.length ? (
            <section className="glitch-group is-domain" aria-label="Same domain">
              <header><h3>Same domain</h3><p>A spelling fact, not a relation: these share a registrable domain.</p></header>
              <ul className="glitch-links">{entry.sameDomain.map(k => <li key={targetKey(k)}><a href={searchUrl({ target: targetKey(k) })}><code>{targetKey(k)}</code></a></li>)}</ul>
            </section>
          ) : null}
        </section>
      )) : (
        <p className="glitch-quiet glitch-ledger-pad">
          {params.target ? <>No target <code>{params.target}</code> in your investigations.</> : <>"{plain(params.q)}" is not a target in your investigations (by exact value or confirmed alias).</>}
        </p>
      )}
      {params.q ? (
        <section className="glitch-card glitch-resolved">
          <Group group={{ ...result.text, key: 'all' }} count={result.text.hits.length}>
            <ul className="glitch-hits">{result.text.hits.map(hit => <Hit key={hit.event.id} hit={hit} titles={titles} unlinked/>)}</ul>
            {result.text.next || result.text.nextOffset ? <p className="glitch-quiet">More mentions exist than shown.</p> : null}
          </Group>
        </section>
      ) : null}
      {result.empty ? <div className="glitch-card glitch-resolved"><Coverage coverage={result.coverage} titles={titles}/></div> : null}
    </div>
  );
}

export function SearchPage({ params }) {
  const q = params.get('q') || '';
  const target = params.get('target') || '';
  const { local } = useInvestigations();
  if (local) return <LocalNotice/>;
  return (
    <div className="glitch-ledger-page">
      <a className="glitch-back" href={BOARD_URL}><Icon name="back"/>Board</a>
      <PageHeader eyebrow="Board" title="Search" description="Across your own investigations only. Results stay in their groups: work on the target, related work over confirmed links, proposed links, and unlinked text."/>
      <SearchBox key={q} initial={q || target}/>
      {q || target ? <SearchResults params={target ? { target } : { q }}/>
        : <div className="glitch-card"><EmptyState glyph="⌁" title="Search a target">Type a site, domain, repository or product.</EmptyState></div>}
    </div>
  );
}
