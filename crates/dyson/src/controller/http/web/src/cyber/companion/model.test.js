import { describe, expect, it } from 'vitest';
import {
  apexOf, attachmentState, currentCompanion, frameUrl, manageLink, openUrl,
} from './model.js';

const HOST = 'quiet-fox-001-ab12cd.swarm.example.com';
const MANAGE = 'https://swarm.example.com/#/companion?glitch=quiet-fox-001-ab12cd';
const INV = '0123456789abcdef0123456789abcdef';

describe('companion model', () => {
  it('extracts apex from instance host', () => {
    expect(apexOf(HOST)).toBe('swarm.example.com');
    expect(apexOf(`${HOST}:443`)).toBe('swarm.example.com');
    expect(apexOf('example.com')).toBe('');
    expect(apexOf('localhost:5180')).toBe('');
    expect(apexOf('127.0.0.1:6080')).toBe('');
  });

  it('builds manageLink with only VM and investigation IDs', () => {
    expect(manageLink({ manageUrl: MANAGE, host: HOST, investigation: INV })).toBe(
      `https://swarm.example.com/#/companion?glitch=quiet-fox-001-ab12cd&investigation=${INV}`,
    );
    expect(manageLink({ manageUrl: `${MANAGE}&role=analyst&evidence=1`, host: HOST, investigation: '' })).toBe(
      'https://swarm.example.com/#/companion?glitch=quiet-fox-001-ab12cd',
    );
    expect(manageLink({ manageUrl: MANAGE, host: HOST, investigation: 'x&role=analyst' })).not.toContain('investigation');
    expect(manageLink({ manageUrl: null, investigation: INV })).toBe('');
    expect(manageLink({ manageUrl: 'http://swarm.example.com/#/companion?glitch=x' })).toBe('');
    expect(manageLink({ manageUrl: 'https://swarm.example.com/#/companion' })).toBe('');
    expect(manageLink({ manageUrl: 'https://swarm.example.com/#/companion?glitch=Bad_ID' })).toBe('');
  });

  it('only frames the read-only view on an https sibling of Swarm apex', () => {
    const ctx = { manageUrl: MANAGE, host: HOST };
    const VIEW = 'https://calm-owl-002-ab12cd.swarm.example.com/_swarm/view/';
    expect(frameUrl(VIEW, ctx)).toBe(VIEW);
    for (const bad of [
      'https://calm-owl-002-ab12cd.swarm.example.com/',
      'https://calm-owl-002-ab12cd.swarm.example.com/_swarm/view',
      'https://calm-owl-002-ab12cd.swarm.example.com/_swarm/view/?x=1',
      'https://calm-owl-002-ab12cd.swarm.example.com/_swarm/view/?',
      'https://calm-owl-002-ab12cd.swarm.example.com/_swarm/view/#x',
      'https://calm-owl-002-ab12cd.swarm.example.com/_swarm/x/../view/',
      'https://calm-owl-002-ab12cd.swarm.example.com/_swarm/view/x',
      'https://calm-owl-002-ab12cd.swarm.example.com/_swarm/%76iew/',
      'http://calm-owl-002-ab12cd.swarm.example.com/_swarm/view/',
      'https://a.b.swarm.example.com/_swarm/view/',
      'https://swarm.example.com/_swarm/view/',
      'https://evil.example.com/_swarm/view/',
      'https://calm-owl.swarm.example.com.evil.test/_swarm/view/',
      'https://user:pw@calm-owl.swarm.example.com/_swarm/view/',
      'https://calm-owl.swarm.example.com:8443/_swarm/view/',
      `https://${HOST}/_swarm/view/`,
      'javascript:alert(1)',
      'data:text/html,hi',
      '',
      null,
      undefined,
    ]) expect(frameUrl(bad, ctx)).toBeNull();
  });

  it('validates openUrl, apex matching, attachment states, and IP refusal', () => {
    const ctx = { manageUrl: MANAGE, host: HOST };
    expect(openUrl('https://calm-owl-002-ab12cd.swarm.example.com/', ctx)).toBe('https://calm-owl-002-ab12cd.swarm.example.com/');
    expect(openUrl('https://evil.example.com/', ctx)).toBeNull();
    expect(openUrl(`https://${HOST}/`, ctx)).toBeNull();
    expect(openUrl('http://calm-owl.swarm.example.com/', ctx)).toBeNull();

    const url = 'https://calm-owl.swarm.example.com/_swarm/view/';
    expect(frameUrl(url, { manageUrl: null, host: HOST })).toBeNull();
    expect(frameUrl(url, { manageUrl: 'http://swarm.example.com/', host: HOST })).toBeNull();
    expect(frameUrl('https://calm-owl.other.test/_swarm/view/', { manageUrl: 'https://other.test/', host: HOST })).toBeNull();

    expect(attachmentState({ attachment: null })).toBe('none');
    expect(attachmentState({ attachment: { live: true } })).toBe('live');
    expect(attachmentState({ attachment: { live: false } })).toBe('expired');
    expect(attachmentState({ attachment: { live: false, revoked_at: 5 } })).toBe('revoked');
    expect(currentCompanion({ companions: [{ id: 'a', status: 'destroyed' }, { id: 'b', status: 'live' }] }).id).toBe('b');
    expect(currentCompanion({ companions: [] })).toBeNull();
    expect(currentCompanion(null)).toBeNull();

    expect(manageLink({ manageUrl: 'https://10.0.0.1/#/companion?glitch=x' })).toBe('');
    expect(frameUrl('https://a.0.0.1/_swarm/view/', { manageUrl: 'https://10.0.0.1/', host: 'b.10.0.0.1' })).toBeNull();
  });
});
