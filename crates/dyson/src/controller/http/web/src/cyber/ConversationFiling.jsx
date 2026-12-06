import React from 'react';
import { useApi } from '../hooks/useApi.js';
import { setCyberClient } from './api.js';
import { rememberInvestigation, useInvestigations } from './ledger/hooks.js';
import { BOARD_URL, investigationUrl } from './ledger/model.js';
import './styles/cyber.css';

// Compact investigation-filing picker rendered beneath Dyson's conversation
// composer when `cyber.enabled` is true. Selecting an investigation binds the
// active conversation via `POST /api/cyber/conversations/{id}/investigation`
// and updates the parent state so subsequent turns also pass `investigation`
// on `POST /api/conversations/{id}/turn`.
export function ConversationFiling({ conv, value = '', onChange }) {
  const client = useApi();
  setCyberClient(client);

  const { list } = useInvestigations();
  const [busy, setBusy] = React.useState(false);
  const [error, setError] = React.useState('');

  React.useEffect(() => {
    setCyberClient(client);
  }, [client]);

  // Show the binding the server already holds, so a reload does not read
  // "None" while turns are still filed to an investigation.
  React.useEffect(() => {
    if (!conv || value || typeof client.conversationInvestigation !== 'function') return undefined;
    let live = true;
    client.conversationInvestigation(conv).then(bound => {
      if (live && bound && typeof onChange === 'function') onChange(bound);
    }).catch(() => {});
    return () => { live = false; };
    // Only when the conversation changes: a later local choice wins.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [conv, client]);

  if (!Array.isArray(list)) return null;

  const selected = list.some(i => i.id === value) ? value : '';

  async function pick(next) {
    setError('');
    if (next) rememberInvestigation(next);
    if (typeof onChange === 'function') onChange(next);
    if (!next || !conv || typeof client.bindConversationInvestigation !== 'function') return;
    setBusy(true);
    try {
      await client.bindConversationInvestigation(conv, next);
    } catch (err) {
      setError((err && err.message) || 'Could not link conversation to investigation.');
    } finally {
      setBusy(false);
    }
  }

  return (
    <div className="cyber-scope cyber-conv-filing">
      <label className="cyber-conv-filing-label" htmlFor="cyber-conv-investigation">
        <span>Investigation</span>
        <select
          id="cyber-conv-investigation"
          value={selected}
          disabled={busy}
          onChange={e => pick(e.target.value)}
        >
          <option value="">None</option>
          {list.map(i => (
            <option key={i.id} value={i.id}>
              {i.title}{i.program ? ` · ${i.program}` : ''}
            </option>
          ))}
        </select>
      </label>
      {selected ? (
        <a className="glitch-ledger-link small" href={investigationUrl(selected)}>Open on Board</a>
      ) : !list.length ? (
        <a className="glitch-ledger-link small" href={BOARD_URL}>Start an investigation</a>
      ) : null}
      {error ? <span className="cyber-conv-filing-err" role="alert">{error}</span> : null}
    </div>
  );
}
