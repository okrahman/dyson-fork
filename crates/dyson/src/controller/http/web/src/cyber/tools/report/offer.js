export const reportTagline = 'Merges finished runs\' findings into one engagement report.';

export function reportVerb(source) {
  const runs = Array.isArray(source?.params?.runs) ? source.params.runs : Array.isArray(source?.runs) ? source.runs : [];
  const title = String(source?.params?.title || source?.title || '').trim();
  const scope = runs.length ? `${runs.length} run${runs.length === 1 ? '' : 's'}` : 'every finished run with findings';
  return title ? `Writing ${title} from ${scope}` : `Writing the report from ${scope}`;
}

export function reportableRuns(runs) {
  return (runs || [])
    .filter(r => r.harness !== 'report' && r.status !== 'running' && r.status !== 'cancelling')
    .sort((a, b) => b.started_at - a.started_at);
}

export function defaultSelection(candidates, draftRuns, limit = 20) {
  const ids = candidates.map(c => c.id);
  if (Array.isArray(draftRuns) && draftRuns.length) return ids.filter(id => draftRuns.includes(id)).slice(0, limit);
  return ids.slice(0, limit);
}
