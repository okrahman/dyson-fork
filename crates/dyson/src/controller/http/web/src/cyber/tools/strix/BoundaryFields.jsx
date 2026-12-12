import React from 'react';
import { ago, stamp } from '../../api.js';
import { BOUNDARY_SUMMARY, boundaryFields } from './boundary.js';

// The engagement boundary of a live scan, as one set of inputs that the
// Strix/API test/Surface/Run-request forms and Dyson's live-target approval
// modal all render. The Rust backend validates every field again.

export function useBoundaryDraft(source) {
  const [edited, setEdited] = React.useState(null);
  const [allowed, setAllowed] = React.useState(false);
  const boundary = edited || boundaryFields(source?.params?.engagement);
  return {
    boundary, source, allowed, setAllowed,
    summarised: Boolean(source) && !edited,
    edit: () => setEdited(boundary),
    setField: (name, value) => { setEdited({ ...boundary, [name]: value }); setAllowed(false); },
    reset: () => { setEdited(null); setAllowed(false); },
  };
}

/** The request's `engagement` object for `host`. */
export function engagementFor(host, draft) {
  const b = draft.boundary;
  return {
    authorization: b.authorization,
    rules_of_engagement: b.rules_of_engagement,
    exclusions: b.exclusions,
    stop_conditions: b.stop_conditions,
    in_scope_host: host,
    max_requests_per_second: Number(b.max_requests_per_second),
    max_duration_minutes: Number(b.max_duration_minutes),
    automated_testing_allowed: draft.allowed,
  };
}

const ENFORCEMENT = 'Dyson gives these terms to Strix and enforces the time limit. It does not enforce the request rate, exclusions, or redirect destinations at the network layer; supervise the run.';

export function BoundaryFields({ host, draft, enforcement = ENFORCEMENT, rateNote = '' }) {
  const { boundary, source, summarised, setField } = draft;
  return (
    <div className="glitch-boundary">
      <p className="glitch-boundary-host">
        {host ? <>In scope: exactly <code>{host}</code>. Subdomains and other hosts are separate assets.</>
          : 'Enter a full http:// or https:// URL to set the in-scope host.'}
      </p>
      {summarised ? (
        <div className="glitch-boundary-summary">
          <div className="glitch-boundary-from">
            <span title={stamp(source.started_at)}>From your scan {ago(source.started_at)}</span>
            <button type="button" className="btn btn-sm" onClick={draft.edit}>Edit</button>
          </div>
          <dl>
            {BOUNDARY_SUMMARY.map(([name, label, unit]) => (
              <React.Fragment key={name}><dt>{label}</dt><dd>{boundary[name]}{rateNote && name === 'max_requests_per_second' ? ' requests/second' : unit || ''}</dd></React.Fragment>
            ))}
          </dl>
          <p className="glitch-footnote">Check these against the program's current rules. {enforcement}</p>
        </div>
      ) : (
        <>
          <p className="glitch-footnote">Copy the program's current rules. {enforcement}</p>
          <label className="glitch-field">Authorization
            <textarea rows={2} value={boundary.authorization} onChange={e => setField('authorization', e.target.value)} required maxLength={2000}
              placeholder="Program name and the rule that permits testing this asset"/>
          </label>
          <label className="glitch-field">Allowed techniques and program rules
            <textarea rows={3} value={boundary.rules_of_engagement} onChange={e => setField('rules_of_engagement', e.target.value)} required maxLength={4000}
              placeholder="Allowed methods, accounts and test window"/>
          </label>
          <label className="glitch-field">Exclusions
            <textarea rows={2} value={boundary.exclusions} onChange={e => setField('exclusions', e.target.value)} required maxLength={2000}
              placeholder="Out-of-scope paths, systems and methods; write None if none"/>
          </label>
          <label className="glitch-field">Stop conditions
            <textarea rows={2} value={boundary.stop_conditions} onChange={e => setField('stop_conditions', e.target.value)} required maxLength={2000}
              placeholder="When to stop immediately, including instability or unexpected data"/>
          </label>
          <div className="glitch-field-pair">
            <label className="glitch-field">Requests per second
              <input type="number" min="0.001" max="10" step="0.001" value={boundary.max_requests_per_second} onChange={e => setField('max_requests_per_second', e.target.value)} required/>
              <small>{rateNote || 'An instruction to Strix, not a network limit.'}</small>
            </label>
            <label className="glitch-field">Time limit (minutes)
              <input type="number" min="1" max="120" step="1" value={boundary.max_duration_minutes} onChange={e => setField('max_duration_minutes', e.target.value)} required/>
              <small>Dyson stops the run at this limit.</small>
            </label>
          </div>
        </>
      )}
      <label className="glitch-check-row"><input type="checkbox" checked={draft.allowed} onChange={e => draft.setAllowed(e.target.checked)} required/>
        <span>The program permits automated testing under these rules</span>
      </label>
    </div>
  );
}
