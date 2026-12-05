import { describe, expect, it } from 'vitest';
import { boundaryFields, rememberedRun, targetHost } from './boundary.js';

const run = (id, host, harness = 'strix') => ({ id, harness, params: host ? { engagement: { in_scope_host: host } } : undefined });

describe('strix boundary helpers', () => {
  it('targetHost is the lowercase host of an HTTP(S) URL only', () => {
    expect(targetHost('https://App.Acme.test:8443/login?x=1')).toBe('app.acme.test');
    expect(targetHost('  http://localhost:3000 ')).toBe('localhost');
    for (const other of ['', './app', '/app', 'app.acme.test', 'ftp://app.acme.test', 'https://', null, undefined]) {
      expect(targetHost(other)).toBe('');
    }
  });

  it('rememberedRun is the newest Strix run of exactly that host', () => {
    const runs = [run('new', 'app.acme.test'), run('m', 'app.acme.test', 'mantis'), run('old', 'app.acme.test'), run('sub', 'api.app.acme.test'), run('local', '')];
    expect(rememberedRun(runs, 'app.acme.test').id).toBe('new');
    expect(rememberedRun(runs, 'api.app.acme.test').id).toBe('sub');
    expect(rememberedRun(runs, 'acme.test')).toBeNull();
    expect(rememberedRun(runs, '')).toBeNull();
    expect(rememberedRun(null, 'app.acme.test')).toBeNull();
    expect(rememberedRun([run('m', 'app.acme.test', 'mantis')], 'app.acme.test')).toBeNull();
  });

  it('boundaryFields are strings with the form defaults', () => {
    expect(boundaryFields(undefined)).toEqual({
      authorization: '', rules_of_engagement: '', exclusions: '', stop_conditions: '',
      max_requests_per_second: '1', max_duration_minutes: '30',
    });
    expect(boundaryFields({ authorization: 'a', rules_of_engagement: 'r', exclusions: 'e', stop_conditions: 's', max_requests_per_second: 0.5, max_duration_minutes: 45, automated_testing_allowed: true, in_scope_host: 'h' })).toEqual({
      authorization: 'a', rules_of_engagement: 'r', exclusions: 'e', stop_conditions: 's',
      max_requests_per_second: '0.5', max_duration_minutes: '45',
    });
    expect(boundaryFields({ authorization: 7 }).authorization).toBe('');
  });
});
