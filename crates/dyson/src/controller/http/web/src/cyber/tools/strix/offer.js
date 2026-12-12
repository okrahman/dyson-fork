import { rememberedRun } from './boundary.js';

const LOCAL = ['./', '../', '/'];

const href = target => `#/cyber/tools/strix?target=${encodeURIComponent(target)}`;

export function strixOffer(text, runs) {
  const value = text.trim();
  if (!value || /\s/.test(value)) return null;
  if (LOCAL.some(prefix => value.startsWith(prefix))) {
    return { title: 'Test this code locally', detail: `Strix tests ${value} inside this VM. Nothing outside it is touched.`, href: href(value) };
  }
  const schemed = /^[a-z][a-z0-9+.-]*:\/\//i.test(value);
  if (schemed && !/^https?:\/\//i.test(value)) return null;
  if (!schemed && (value.includes('@') || /\/.*:/.test(value))) return null;
  const target = schemed ? value : `https://${value}`;
  let url;
  try { url = new URL(target); } catch { return null; }
  const host = url.hostname.toLowerCase();
  if (!(host.includes('.') || host === 'localhost' || host.startsWith('['))) return null;
  if (/^(www\.)?github\.com$/.test(host) && url.pathname.split('/').filter(Boolean).length >= 2) return null;
  const detail = rememberedRun(runs, host)
    ? `Strix probes ${url.host} like an attacker. The engagement boundary from your last scan is filled in for you to confirm.`
    : `Strix probes ${url.host} like an attacker. You confirm the engagement boundary next.`;
  return { title: 'Test the live app', detail, href: href(target) };
}

export const strixTagline = 'Probes a live web app like an attacker, or tests code in this VM.';

export function strixVerb(source) {
  const target = String(source?.target || '').trim();
  if (!target) return 'Preparing a scan';
  return LOCAL.some(prefix => target.startsWith(prefix)) ? `Testing ${target}` : `Scanning ${target}`;
}
