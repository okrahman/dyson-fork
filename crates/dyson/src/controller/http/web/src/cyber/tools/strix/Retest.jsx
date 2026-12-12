import React from 'react';
import { ACTIVE, api, fileUrl } from '../../api.js';
import { loadFindings } from '../../runs/findings.js';
import { runUrl } from '../../runs/RunViews.jsx';
import { VERDICTS, canRetest, parseVerdict, retestHref, retestId } from './retest.js';

export function StrixFindingAction({ run, finding }) {
  if (!canRetest(run, finding)) return null;
  return (
    <a className="btn btn-sm btn-ghost" href={retestHref(run.id, retestId(finding))}
      title="Replay this finding with Strix and record whether it still reproduces">Retest</a>
  );
}

export function RetestBanner({ run }) {
  const source = run.params?.retest_run;
  const finding = run.params?.finding;
  const active = ACTIVE.has(run.status);
  const [result, setResult] = React.useState(undefined);
  React.useEffect(() => {
    if (!source || active) return undefined;
    let live = true;
    api(fileUrl(run.id, 'retest.json'))
      .then(body => live && setResult(parseVerdict(typeof body === 'string' ? body : JSON.stringify(body))))
      .catch(() => live && setResult(null));
    return () => { live = false; };
  }, [run.id, source, active]);
  if (!source || typeof source !== 'string' || typeof finding !== 'string') return null;
  const original = <a href={runUrl(source, 'findings', finding)}>original finding <code>{finding}</code></a>;
  if (active) return <div className="glitch-outcome tone-neutral"><span>Retesting the {original}.</span></div>;
  if (result === undefined) return null;
  const [label, tone] = VERDICTS[result?.verdict] || VERDICTS.inconclusive;
  return (
    <div className={`glitch-outcome tone-${tone}`} role="status">
      <span><strong>{label}</strong>{result?.title ? <> · {result.title}</> : null} · {original}</span>
      <span>{result ? result.summary : 'This retest recorded no verdict.'}</span>
    </div>
  );
}

export function useRetestSource(retest, runs, onError) {
  const listed = retest ? (runs || []).find(r => r.id === retest.run) : null;
  const [fetched, setFetched] = React.useState(null);
  const [state, setState] = React.useState({ finding: null, error: '' });
  const source = listed || (fetched?.id === retest?.run ? fetched : null);
  React.useEffect(() => {
    if (!retest || listed) return;
    api(`/api/cyber/runs/${retest.run}`).then(setFetched).catch(err => setState({ finding: null, error: err.message }));
  }, [retest?.run, Boolean(listed)]);
  React.useEffect(() => {
    if (!retest || !source) return undefined;
    let live = true;
    setState({ finding: null, error: '' });
    api(`/api/cyber/runs/${source.id}/files`)
      .then(files => loadFindings(source.id, files))
      .then(({ findings }) => {
        if (!live) return;
        const found = (findings || []).find(f => retestId(f) === retest.finding) || null;
        setState({ finding: found, error: found ? '' : `Finding ${retest.finding} is not in that run` });
      })
      .catch(err => { if (live) { setState({ finding: null, error: err.message }); onError(err.message); } });
    return () => { live = false; };
  }, [retest?.run, retest?.finding, source?.id]);
  return { source, ...state };
}
