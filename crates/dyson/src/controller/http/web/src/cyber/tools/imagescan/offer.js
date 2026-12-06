const LOCAL = ['./', '../', '/'];

const COMPONENT = /^[a-z0-9]+(?:(?:[._]|__|-+)[a-z0-9]+)*$/;
const TAG = /^[A-Za-z0-9_][A-Za-z0-9_.-]{0,127}$/;
const DIGEST = /^sha256:[0-9a-f]{64}$/;
const LABEL = /^[A-Za-z0-9](?:[A-Za-z0-9-]{0,61}[A-Za-z0-9])?$/;
const PRIVATE = /(^localhost$|\.(localhost|local|internal|svc|lan|intranet)$|\.home\.arpa$)/i;
const KNOWN = /^(docker\.io|index\.docker\.io|registry-1\.docker\.io|ghcr\.io|quay\.io|gcr\.io|[a-z0-9-]+\.gcr\.io|[a-z0-9-]+-docker\.pkg\.dev|public\.ecr\.aws|[0-9]+\.dkr\.ecr\.[a-z0-9-]+\.amazonaws\.com|[a-z0-9]+\.azurecr\.io|mcr\.microsoft\.com|registry\.gitlab\.com|registry\.k8s\.io|cgr\.dev|nvcr\.io)$/i;
const IAC_FILE = /(^(Dockerfile|Containerfile)([._-].*)?$|\.(dockerfile|ya?ml|tf|tfvars|hcl)$|^Chart\.ya?ml$)/i;
const IAC_DIR = /^(k8s|kube|kubernetes|manifests?|helm|charts?|terraform|tf|infra|infrastructure|deploy(ments?)?|iac)$/i;

const href = target => `#/cyber/tools/imagescan?target=${encodeURIComponent(target)}`;

export function imageReference(text) {
  const value = String(text || '');
  if (!value || value.length > 512 || value.startsWith('-') || /[\s\x00-\x1f\x7f]|[^\x20-\x7e]|:\/\//.test(value)) return null;
  const at = value.indexOf('@');
  const rest = at < 0 ? value : value.slice(0, at);
  const digest = at < 0 ? null : value.slice(at + 1);
  if (digest !== null && !DIGEST.test(digest)) return null;
  const slash = rest.indexOf('/');
  const first = slash < 0 ? '' : rest.slice(0, slash);
  const registry = first && (first.includes('.') || first.includes(':') || first === 'localhost') ? first : null;
  const path = registry ? rest.slice(slash + 1) : rest;
  const lastSlash = path.lastIndexOf('/');
  const colon = path.indexOf(':', lastSlash + 1);
  const repository = colon < 0 ? path : path.slice(0, colon);
  const tag = colon < 0 ? null : path.slice(colon + 1);
  if (!repository || repository.length > 255 || !repository.split('/').every(p => COMPONENT.test(p))) return null;
  if (tag !== null && !TAG.test(tag)) return null;
  if (registry) {
    const [host, port, extra] = registry.split(':');
    if (extra !== undefined || (port !== undefined && !(/^\d{1,5}$/.test(port) && +port > 0 && +port < 65536))) return null;
    const labels = host.split('.');
    if (host.length > 253 || labels.length < 2 || !labels.every(l => LABEL.test(l)) || /^\d+$/.test(labels.at(-1)) || PRIVATE.test(host)) return null;
  }
  return { registry, repository, tag, digest };
}

function iacPath(value) {
  const parts = value.split('/').filter(part => part && part !== '.' && part !== '..');
  const last = parts.at(-1) || '';
  return IAC_FILE.test(last) || parts.some(part => IAC_DIR.test(part));
}

export function imagescanOffer(text) {
  const value = text.trim();
  if (!value || /\s/.test(value)) return null;
  if (LOCAL.some(prefix => value.startsWith(prefix))) {
    if (!iacPath(value)) return null;
    return { title: 'Check the configuration', detail: `Image scan checks ${value} for Dockerfile, Kubernetes, Terraform and Helm misconfigurations, inside this VM with no network.`, href: href(value) };
  }
  const ref = imageReference(value);
  if (!ref) return null;
  const hostLike = !ref.registry && !ref.repository.includes('/') && (ref.repository.includes('.') || ref.repository === 'localhost');
  if (hostLike && (ref.tag === null || /^\d+$/.test(ref.tag)) && !ref.digest) return null;
  if (!ref.tag && !ref.digest && !(ref.registry && KNOWN.test(ref.registry))) return null;
  return {
    title: 'Scan the image',
    detail: `Image scan pulls ${value} and lists vulnerable packages with the versions that fix them, misconfigurations and embedded secrets. No tokens, a few minutes.`,
    href: href(value),
  };
}

export const imagescanTagline = 'Scans a container image or infrastructure-as-code for vulnerable packages, misconfigurations and secrets.';

export function imagescanVerb(source) {
  const target = String(source?.target || '').trim();
  if (!target) return 'Preparing an image scan';
  return LOCAL.some(prefix => target.startsWith(prefix)) ? `Checking ${target}` : `Scanning image ${target}`;
}
