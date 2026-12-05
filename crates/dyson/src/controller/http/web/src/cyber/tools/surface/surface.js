const LABEL = /^[a-z0-9](?:[a-z0-9-]{0,61}[a-z0-9])?$/;

export function hostName(text) {
  const host = String(text || '').trim().toLowerCase();
  const labels = host.split('.');
  if (!host || host.length > 253 || labels.length < 2 || !labels.every(l => LABEL.test(l)) || /^\d+$/.test(labels[labels.length - 1])) return '';
  return host;
}

const IPV4 = /^(25[0-5]|2[0-4]\d|1\d\d|[1-9]?\d)(\.(25[0-5]|2[0-4]\d|1\d\d|[1-9]?\d)){3}$/;

export function probeHost(target) {
  const value = String(target || '').trim();
  if (/^https?:\/\//i.test(value)) {
    try {
      const url = new URL(value);
      if (url.username || url.password || url.hash) return '';
      return IPV4.test(url.hostname) ? url.hostname : hostName(url.hostname);
    } catch { return ''; }
  }
  if (/[/:@?#\s]/.test(value)) return '';
  return IPV4.test(value) ? value : hostName(value);
}

export function boundaryRun(runs, host) {
  if (!host) return null;
  return (runs || []).find(run => run.params?.engagement?.in_scope_host === host) || null;
}

export const surfaceHref = (mode, target) => `#/cyber/tools/surface?mode=${mode}&target=${encodeURIComponent(target)}`;
export const mapHref = runId => `#/cyber/tools/surface?map=${encodeURIComponent(runId)}`;

export function strixHref(target) {
  const value = String(target || '').trim();
  const url = /^https?:\/\//i.test(value) ? value : `https://${value}`;
  if (!probeHost(url)) return null;
  return `#/cyber/tools/strix?target=${encodeURIComponent(url)}`;
}

const list = value => (Array.isArray(value) ? value : []);
const text = value => (value === null || value === undefined ? '' : String(value));

export function readMap(json) {
  const m = json && typeof json === 'object' ? json : {};
  return {
    mode: m.mode === 'probe' ? 'probe' : 'passive',
    target: text(m.target),
    host: text(m.host),
    hosts: list(m.hosts).map(h => ({ host: text(h?.host), addresses: Array.isArray(h?.addresses) ? h.addresses.map(text) : null, sources: list(h?.sources).map(text) })),
    sources: list(m.sources).map(s => ({ name: text(s?.name), results: s?.results ?? null, errors: s?.errors ?? null })),
    ports: list(m.ports).filter(p => Number.isInteger(p)),
    services: list(m.services).map(s => ({ url: text(s?.url), status: text(s?.status_code), title: text(s?.title), server: text(s?.webserver), tech: list(s?.tech).map(text), tls: s?.tls && typeof s.tls === 'object' ? s.tls : null })),
    endpoints: list(m.endpoints).map(e => ({ url: text(e?.url), method: text(e?.method) || 'GET', status: text(e?.status_code), type: text(e?.content_type) })),
    forms: list(m.forms).map(f => ({ page: text(f?.page), method: text(f?.method), action: text(f?.action), parameters: list(f?.parameters).map(text) })),
    parameters: list(m.parameters).map(text),
    phases: list(m.phases).map(p => ({ name: text(p?.name), tool: text(p?.tool), status: text(p?.status), detail: text(p?.detail), errors: list(p?.errors).map(text) })),
    notCovered: list(m.not_covered).map(text),
  };
}
