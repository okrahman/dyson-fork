import React from 'react';
import { useInvestigationTitle } from './hooks.js';
import { BOARD_URL, investigationUrl } from './model.js';
import { MAX_LEDGER_READ } from './api.js';

// The run and conversation forms' optional investigation, and the link a run
// page shows to its investigation.

export function InvestigationPicker({ choice, id, hint, reads }) {
  if (!choice.available) return null;
  const others = choice.value ? choice.list.filter(i => i.id !== choice.value) : [];
  const toggle = (other, on) => choice.setReads(on ? [...choice.reads, other].slice(0, MAX_LEDGER_READ) : choice.reads.filter(x => x !== other));
  return (
    <div className="glitch-ledger-pickset">
      <label className="glitch-field glitch-ledger-pick" htmlFor={id}>
        <span className="glitch-field-row">Investigation <em>optional</em></span>
        <select id={id} value={choice.value} onChange={e => choice.setValue(e.target.value)}>
          <option value="">None</option>
          {choice.list.map(i => <option key={i.id} value={i.id}>{i.title}</option>)}
        </select>
        {hint ? <small>{hint}</small> : null}
        {!choice.list.length ? <small><a href={BOARD_URL}>Start an investigation</a> on the Board to file work in one.</small> : null}
      </label>
      {reads && others.length ? (
        <details className="glitch-disclosure glitch-ledger-reads" open={choice.reads.length > 0}>
          <summary>Also let the run read other investigations{choice.reads.length ? ` · ${choice.reads.length}` : ''}</summary>
          <p className="glitch-ledger-warn" role="note">
            Text from one investigation can be quoted into this one's notes or sent toward this run's target. Different
            programs have different rules: grant only investigations whose text may cross into this program.
          </p>
          <fieldset className="glitch-ledger-readlist">
            <legend className="glitch-visually-hidden">Investigations this run may read</legend>
            {others.map(i => (
              <label key={i.id} className="glitch-toggle">
                <input type="checkbox" checked={choice.reads.includes(i.id)} onChange={e => toggle(i.id, e.target.checked)}
                  disabled={!choice.reads.includes(i.id) && choice.reads.length >= MAX_LEDGER_READ}/>
                {i.title}{i.program ? ` · ${i.program}` : ''}
              </label>
            ))}
          </fieldset>
          <small className="glitch-quiet">At most {MAX_LEDGER_READ}. The grant is recorded in the investigation.</small>
        </details>
      ) : null}
    </div>
  );
}

/** A link to investigation `id`, by title once the list is known. */
export function InvestigationLink({ id, className = '' }) {
  const title = useInvestigationTitle(id);
  return (
    <a className={`glitch-ledger-link ${className}`.trim()} href={investigationUrl(id)}>
      Investigation: {title || id.slice(0, 8)}
    </a>
  );
}
