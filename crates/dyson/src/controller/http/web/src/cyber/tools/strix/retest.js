// A Strix retest replays one finding of a finished run (any tool) against
// that run's own target and records a verdict in retest.json.

export const FINDING_ID = /^[A-Za-z0-9][A-Za-z0-9._:@+-]{0,127}$/;

const LOCAL = ['./', '../', '/'];

export function retestId(finding) {
  const id = String(finding?.id || '');
  const key = String(finding?.key || '');
  const named = id ? (key === id ? id : '') : /^[mg]\d+$/.test(key) ? key : '';
  return FINDING_ID.test(named) ? named : '';
}

export function retestTarget(run) {
  const target = String((run?.harness === 'mantis' ? run?.params?.repository : run?.target) || '');
  if (LOCAL.some(prefix => target.startsWith(prefix))) return target;
  if (!/^https?:\/\//i.test(target)) return '';
  try {
    const url = new URL(target);
    return url.hostname && !url.username && !url.password && !target.includes('#') ? target : '';
  } catch { return ''; }
}

export function canRetest(run, finding) {
  return (run?.status === 'completed' || run?.status === 'findings')
    && Boolean(retestTarget(run)) && Boolean(retestId(finding));
}

export const retestHref = (runId, finding) => `#/cyber/tools/strix?retest=${runId}&finding=${encodeURIComponent(finding)}`;

export const VERDICTS = {
  fixed: ['Not reproduced', 'ok'],
  still_open: ['Still open', 'danger'],
  inconclusive: ['Inconclusive', 'warn'],
};

export function parseVerdict(text) {
  let record;
  try { record = JSON.parse(text); } catch { return null; }
  if (!record || typeof record !== 'object' || !VERDICTS[record.verdict]) return null;
  const str = value => (typeof value === 'string' ? value : '');
  return { verdict: record.verdict, summary: str(record.summary), title: str(record.title),
    finding: str(record.finding), source_run: str(record.source_run) };
}
