import { hostName, surfaceHref } from './surface.js';

export function surfaceOffer(text) {
  const domain = hostName(text);
  if (!domain) return null;
  return {
    title: 'Map the attack surface',
    detail: `Surface map lists ${domain}'s subdomains from public sources. Nothing is sent to its hosts; probing one needs its engagement boundary.`,
    href: surfaceHref('passive', domain),
  };
}

export const surfaceTagline = 'Maps the hosts, ports and pages a domain exposes.';

export function surfaceVerb(source) {
  const target = String(source?.target || '').trim();
  if (!target) return 'Preparing a surface map';
  return source?.mode === 'probe' ? `Probing ${target}` : `Mapping ${target}`;
}
