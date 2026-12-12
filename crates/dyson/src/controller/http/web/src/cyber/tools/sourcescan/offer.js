import { githubRepository } from '../mantis/offer.js';

const LOCAL = ['./', '../', '/'];
const FOCUS_MAX = 4000;

const href = target => `#/cyber/tools/sourcescan?target=${encodeURIComponent(target)}`;

export function sourcescanOffer(text) {
  const value = text.trim();
  if (!value || /\s/.test(value)) return null;
  if (LOCAL.some(prefix => value.startsWith(prefix))) {
    return { title: 'Scan this code', detail: `Source scan checks ${value} for code flaws, vulnerable dependencies and committed secrets in a minute or two, without a model.`, href: href(value) };
  }
  const repository = githubRepository(value);
  if (!repository) return null;
  return {
    title: 'Scan the source',
    detail: `Source scan checks ${repository} for code flaws, vulnerable dependencies and committed secrets in a minute or two, without a model. You pick the branch next.`,
    href: href(repository),
  };
}

export const sourcescanTagline = 'Scans source for code flaws, vulnerable dependencies and secrets, fast and without a model.';

export function sourcescanVerb(source) {
  const target = String(source?.target || '').trim();
  if (!target) return 'Preparing a scan';
  if (LOCAL.some(prefix => target.startsWith(prefix)) || target.includes('@')) return `Scanning ${target}`;
  const repository = githubRepository(target) || target;
  return `Scanning ${repository}@${String(source.branch || '').trim() || 'default branch'}`;
}

const clip = (value, max) => {
  const text = String(value ?? '').replace(/\s+/g, ' ').trim();
  return text.length > max ? `${text.slice(0, max - 1)}…` : text;
};

export function mantisFocus(findings) {
  const list = (Array.isArray(findings) ? findings : []).filter(f => f && typeof f === 'object');
  if (!list.length) {
    return 'A rule-based source scan found nothing. Look for what rules miss: authorization, business logic and data flows across files.';
  }
  const code = list.filter(f => f.source === 'semgrep' || f.category === 'misconfiguration');
  const secrets = list.filter(f => f.source === 'gitleaks');
  const packages = [...new Set(list.filter(f => String(f.category || '').startsWith('vulnerable dependency'))
    .map(f => clip(String(f.title || '').split(':')[0], 60)).filter(Boolean))];
  const lines = ['A rule-based source scan (Semgrep, Trivy, gitleaks) flagged these. Confirm or rule out each one, and look for related flaws it could not see:'];
  for (const f of code.slice(0, 15)) {
    lines.push(`- ${clip(f.severity, 10)}: ${clip(f.title, 100)} at ${clip(f.location, 120)}`);
  }
  if (code.length > 15) lines.push(`- and ${code.length - 15} more code findings`);
  if (secrets.length) {
    const files = [...new Set(secrets.map(f => clip(String(f.location || '').split(':')[0], 120)))].slice(0, 8);
    lines.push(`Committed secrets in: ${files.join(', ')}. Check what the credentials reach.`);
  }
  if (packages.length) {
    lines.push(`Vulnerable dependencies: ${packages.slice(0, 12).join(', ')}${packages.length > 12 ? ', …' : ''}. Check whether the vulnerable code is reachable.`);
  }
  const text = lines.join('\n');
  return text.length > FOCUS_MAX ? `${text.slice(0, FOCUS_MAX - 1)}…` : text;
}

export function mantisHandoff(run, findings) {
  const params = new URLSearchParams({
    repository: String(run?.params?.target || ''),
    branch: String(run?.params?.branch || ''),
    focus: mantisFocus(findings),
  });
  return `#/cyber/tools/mantis?${params}`;
}
