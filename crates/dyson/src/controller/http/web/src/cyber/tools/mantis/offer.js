export function githubRepository(text) {
  let rest = text.trim();
  if (!rest || /\s/.test(rest) || ['./', '../', '/'].some(prefix => rest.startsWith(prefix))) return null;
  const schemed = /^[a-z][a-z0-9+.-]*:\/\//i.test(rest);
  if (schemed && !/^https?:\/\//i.test(rest)) return null;
  rest = rest.replace(/^https?:\/\//i, '').replace(/^www\./i, '');
  const slash = rest.indexOf('/');
  const onGithub = slash > 0 && rest.slice(0, slash).toLowerCase() === 'github.com';
  if (schemed && !onGithub) return null;
  const parts = (onGithub ? rest.slice(slash + 1) : rest).replace(/[?#].*$/, '').split('/').filter(Boolean);
  if (onGithub ? parts.length < 2 : parts.length !== 2) return null;
  const owner = parts[0];
  const name = parts[1].replace(/\.git$/, '');
  if (!/^[A-Za-z0-9][A-Za-z0-9-]{0,38}$/.test(owner) || !/^[A-Za-z0-9._-]{1,100}$/.test(name) || name === '.' || name === '..') return null;
  return `${owner}/${name}`;
}

export function mantisOffer(text) {
  const repository = githubRepository(text);
  if (!repository) return null;
  return {
    title: 'Review the source',
    detail: `Mantis reads ${repository} for vulnerabilities. You pick the branch next, and can hand its findings to Strix afterwards.`,
    href: `#/cyber/tools/mantis?repository=${encodeURIComponent(repository)}`,
  };
}

export const mantisTagline = 'Reviews a GitHub repository\'s source for vulnerabilities.';

export function mantisVerb(source) {
  if (source?.target) return `Reviewing ${source.target}`;
  const repository = String(source?.repository || '').trim()
    .replace(/^https?:\/\//i, '').replace(/^(www\.)?github\.com\//i, '').replace(/\.git$|\/$/g, '');
  if (!repository) return 'Preparing a review';
  return `Reviewing ${repository}@${String(source.branch || '').trim() || 'default branch'}`;
}
