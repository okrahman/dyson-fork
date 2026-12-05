// The engagement boundary of a Strix web scan, and the one remembered for a
// host: the boundary of the newest Strix run of that host.

/** The lowercase host of an HTTP(S) target, or '' for anything else. */
export function targetHost(target) {
  const value = String(target || '').trim();
  if (!/^https?:\/\//i.test(value)) return '';
  try { return new URL(value).hostname.toLowerCase(); } catch { return ''; }
}

/** The newest Strix run whose boundary is for `host`, or null. `runs` is
 * newest first, as GET /api/cyber/runs returns it; null while loading. */
export function rememberedRun(runs, host) {
  if (!host) return null;
  return (runs || []).find(run => run.harness === 'strix' && run.params?.engagement?.in_scope_host === host) || null;
}

/** The newest run of any tool whose boundary is for `host`, or null. */
export function boundaryRun(runs, host) {
  if (!host) return null;
  return (runs || []).find(run => run.params?.engagement?.in_scope_host === host) || null;
}

const text = value => (typeof value === 'string' ? value : '');

/** The form's boundary fields from a run's `params.engagement` (or nothing).
 * Every value is a string, as the inputs hold them. */
export function boundaryFields(engagement) {
  const e = engagement || {};
  return {
    authorization: text(e.authorization),
    rules_of_engagement: text(e.rules_of_engagement),
    exclusions: text(e.exclusions),
    stop_conditions: text(e.stop_conditions),
    max_requests_per_second: String(e.max_requests_per_second ?? 1),
    max_duration_minutes: String(e.max_duration_minutes ?? 30),
  };
}

/** [field, label, unit] rows of the read-only summary. */
export const BOUNDARY_SUMMARY = [
  ['authorization', 'Authorization'],
  ['rules_of_engagement', 'Program rules'],
  ['exclusions', 'Exclusions'],
  ['stop_conditions', 'Stop conditions'],
  ['max_requests_per_second', 'Requested rate', ' requests/second (instruction only)'],
  ['max_duration_minutes', 'Time limit', ' minutes'],
];
