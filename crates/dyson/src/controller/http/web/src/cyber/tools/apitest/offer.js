const SCHEMA_PATH = /(\/(openapi|swagger)[^/]*\.(json|ya?ml)|\/(v[23]\/)?api-docs)$/i;

export function apiTarget(text) {
  const value = String(text || '').trim();
  if (!value || /\s/.test(value) || ['./', '../', '/'].some(prefix => value.startsWith(prefix))) return null;
  const schemed = /^[a-z][a-z0-9+.-]*:\/\//i.test(value);
  if (schemed && !/^https?:\/\//i.test(value)) return null;
  let url;
  try { url = new URL(schemed ? value : `https://${value}`); } catch { return null; }
  const host = url.hostname.toLowerCase();
  if (!(host.includes('.') || host === 'localhost' || host.startsWith('[')) || url.username || url.password) return null;
  if (/^(www\.)?github\.com$/.test(host)) return null;
  const path = url.pathname.replace(/\/+$/, '');
  if (SCHEMA_PATH.test(path)) {
    return { target: url.origin, schema: `${url.origin}${url.pathname}${url.search}` };
  }
  const segments = path.split('/');
  const at = segments.findIndex(segment => /^api/i.test(segment));
  if (at < 0) return null;
  return { target: url.origin + segments.slice(0, at + 1).join('/'), schema: '' };
}

export function apitestOffer(text) {
  const found = apiTarget(text);
  if (!found) return null;
  const params = new URLSearchParams({ target: found.target });
  if (found.schema) params.set('schema', found.schema);
  return {
    title: 'Test the API',
    detail: found.schema
      ? `API test generates requests from this OpenAPI document and checks ${found.target}'s answers. You confirm the engagement boundary next.`
      : `API test finds ${found.target}'s OpenAPI document and checks its answers to generated requests. You confirm the engagement boundary next.`,
    href: `#/cyber/tools/apitest?${params}`,
  };
}

export const apitestTagline = 'Tests an HTTP API against its OpenAPI schema: server errors, schema violations, validation and auth gaps.';

export function apitestVerb(source) {
  const target = String(source?.target || '').trim();
  return target ? `Testing the API at ${target}` : 'Preparing an API test';
}

export function boundaryRun(runs, host) {
  if (!host) return null;
  return (runs || []).find(run => run.params?.engagement?.in_scope_host === host) || null;
}
