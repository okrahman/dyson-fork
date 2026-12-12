// The Companion tab's pure helpers (model.test.js). The companion is a
// separate microVM that Swarm hires for this Cyber VM; Dyson only shows it.
// Nothing here creates, changes or destroys anything: that happens on the
// Swarm apex, which this page links to.

const LABEL = /^[a-z0-9](?:[a-z0-9-]{0,61}[a-z0-9])?$/;
const INVESTIGATION = /^[0-9a-f]{32}$/;

/** `host` without a port, lowercased, without a trailing dot. */
function bareHost(host) {
  const value = String(host || '').trim().toLowerCase().replace(/\.$/, '');
  if (value.startsWith('[')) return '';
  return value.replace(/:\d+$/, '');
}

/** The Swarm apex of an instance host: the host without its first label,
 * or '' when the host has fewer than three labels. */
export function apexOf(host) {
  const labels = bareHost(host).split('.');
  if (labels.length < 3 || !labels.every(l => LABEL.test(l)) || /^\d+$/.test(labels[labels.length - 1])) return '';
  return labels.slice(1).join('.');
}

export const isInvestigationId = id => INVESTIGATION.test(String(id || ''));
export const isInstanceId = id => LABEL.test(String(id || ''));

/** The apex host named by Swarm's `manage_url` (https only), or ''. */
export function apexFromManageUrl(manageUrl) {
  let url;
  try { url = new URL(String(manageUrl || '')); } catch { return ''; }
  if (url.protocol !== 'https:' || url.username || url.password || url.port) return '';
  const host = bareHost(url.hostname);
  const labels = host.split('.');
  const named = labels.length >= 2 && labels.every(l => LABEL.test(l)) && !/^\d+$/.test(labels[labels.length - 1]);
  return named ? host : '';
}

/** The `glitch` ID in Swarm's `manage_url`, or ''. */
function glitchFromManageUrl(manageUrl) {
  try {
    const hash = new URL(String(manageUrl || '')).hash;
    const id = new URLSearchParams(hash.split('?')[1] || '').get('glitch') || '';
    return isInstanceId(id) ? id : '';
  } catch { return ''; }
}

/** The apex page that creates and manages this VM's companion:
 * `https://<apex>/#/companion?glitch=<id>[&investigation=<id>]`. */
export function manageLink({ manageUrl, investigation }) {
  const apex = apexFromManageUrl(manageUrl);
  const glitch = apex && glitchFromManageUrl(manageUrl);
  if (!apex || !glitch) return '';
  const params = new URLSearchParams({ glitch });
  if (isInvestigationId(investigation)) params.set('investigation', investigation);
  return `https://${apex}/#/companion?${params}`;
}

/** The companion host in `url` when it is an `https://` address with no
 * credentials or port, exactly one label in front of the apex Swarm named
 * (`manage_url`), that apex being this page's own apex, and not this
 * page's own host; else null. */
function siblingHost(url, { manageUrl, host }) {
  const apex = apexFromManageUrl(manageUrl);
  if (!apex || apex !== apexOf(host)) return null;
  let parsed;
  try { parsed = new URL(String(url || '')); } catch { return null; }
  if (parsed.protocol !== 'https:' || parsed.username || parsed.password || parsed.port) return null;
  const target = bareHost(parsed.hostname);
  if (target === bareHost(host) || !target.endsWith(`.${apex}`)) return null;
  const label = target.slice(0, -(apex.length + 1));
  return LABEL.test(label) ? { target, parsed } : null;
}

/** The path of the companion's read-only view, the only page framed. */
export const VIEW_PATH = '/_swarm/view/';

/** The URL to frame: the companion's read-only `view_url`, only when it is
 * exactly `https://<sibling host>/_swarm/view/` (no query or fragment), else
 * null. Never the companion's interactive `url`. */
export function frameUrl(viewUrl, ctx) {
  const ok = siblingHost(viewUrl, ctx);
  if (!ok) return null;
  const exact = `https://${ok.target}${VIEW_PATH}`;
  return String(viewUrl) === exact ? exact : null;
}

/** The companion's own address for "Open in its own tab" (a new top-level
 * tab), under the same host rules; null otherwise. */
export function openUrl(url, ctx) {
  const ok = siblingHost(url, ctx);
  return ok ? `https://${ok.target}${ok.parsed.pathname}${ok.parsed.search}` : null;
}

/** The companion to show from `GET /_swarm/companion/v1`: the first one
 * that is not destroyed, or null. */
export function currentCompanion(answer) {
  const list = Array.isArray(answer?.companions) ? answer.companions : [];
  return list.find(c => c && c.status !== 'destroyed') || null;
}

/** The companion's ledger attachment: live, expired, revoked or none. */
export function attachmentState(companion) {
  const a = companion?.attachment;
  if (!a) return 'none';
  if (a.revoked_at) return 'revoked';
  return a.live ? 'live' : 'expired';
}

export const ATTACHMENT = {
  live: ['Attached', 'ok'],
  expired: ['Attachment expired', 'warn'],
  revoked: ['Attachment revoked', 'neutral'],
  none: ['Not attached', 'neutral'],
};

export const RUNTIME = { claude: 'Claude Code', codex: 'Codex' };
export const ROLE = { reviewer: 'Reviewer', analyst: 'Analyst' };
export const runtimeLabel = runtime => RUNTIME[runtime] || String(runtime || 'Unknown');
export const roleLabel = role => ROLE[role] || String(role || '');
