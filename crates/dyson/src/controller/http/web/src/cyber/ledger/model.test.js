import { describe, expect, it } from 'vitest';
import { readFileSync, readdirSync } from 'node:fs';
import { join, resolve } from 'node:path';
import { LedgerError } from './api.js';
import {
  BOARD_URL, GROUPS, RUN_REQUEST_STATE, actorOf, captureCoverage, describeError, eventSummary, gateLine, investigationUrl, isLocalAnswer,
  kindLabel, mergeEvents, mirrorLine, parseSearch, pathSteps, plain, requestInvestigation, searchSections, searchUrl,
  searchUrlFor, sortRunRequests, staleReason, taintOf, typedHost, versionNote,
} from './model.js';

const INV = '0123456789abcdef0123456789abcdef';
const ev = (seq, kind, extra = {}) => ({ id: `i:${INV}:1:${seq}`, seq, kind, at: '2026-11-12T12:00:00.000Z', ...extra });

describe('ledger model', () => {
  it('labels every actor kind distinctly and flags declared reviewer labels', () => {
    const attachments = [{ attachment_id: 'att1', label: 'Mythos review' }];
    expect(actorOf({ kind: 'operator', user_id: 'alice' })).toEqual({ kind: 'person', label: 'Person', detail: 'alice' });
    expect(actorOf({ kind: 'glitch', session_id: 'abcdef0123' }).kind).toBe('model');
    expect(actorOf({ kind: 'strix', run_id: 'r' }).kind).toBe('tool');
    expect(actorOf({ kind: 'strix', run_id: 'r' }).label).toBe('Tool · strix');
    expect(actorOf({ kind: 'importer', source: 'mantis' })).toEqual({ kind: 'importer', label: 'Importer', detail: 'mantis' });
    const reviewer = actorOf({ kind: 'attached', attachment_id: 'att1', user_id: 'alice' }, attachments);
    expect(reviewer.kind).toBe('reviewer');
    expect(reviewer.detail).toBe('Mythos review');
    expect(reviewer.declared).toBe(true);
    const unknown = actorOf({ kind: 'attached', attachment_id: 'zzzzzzzzzz' }, attachments);
    expect(unknown.declared).toBe(false);
    expect(actorOf({ kind: 'server' }).kind).toBe('server');
    const kinds = new Set(['operator', 'glitch', 'strix', 'importer', 'attached', 'server'].map(k => actorOf({ kind: k }).kind));
    expect(kinds.size).toBe(6);
  });

  it('labels taint apart from actor', () => {
    expect(taintOf('operator').label).toBe("Person's statement");
    expect(taintOf('agent').label).toBe('Model proposal');
    expect(taintOf('tool').label).toBe('Tool output');
    expect(taintOf('system').label).toBe('System record');
    expect(taintOf('weird').label).toBe('Taint: weird');
  });

  it('keeps ledger values as plain text, never markup', () => {
    expect(plain('<img src=x onerror=alert(1)>')).toBe('<img src=x onerror=alert(1)>');
    expect(plain(null)).toBe('');
    expect(plain(3)).toBe('3');
    expect(plain({ a: 1 })).toBe('{"a":1}');
    const summary = eventSummary(ev(1, 'capture_gap', { data: { source: 'strix', reason: '**bold** [x](javascript:alert(1))' } }));
    expect(summary).toBe('strix: **bold** [x](javascript:alert(1))');
  });

  it('no ledger view renders Markdown or raw HTML', () => {
    const dir = resolve(process.cwd(), 'src/cyber/ledger');
    const views = readdirSync(dir).filter(f => f.endsWith('.jsx'));
    expect(views.length).toBeGreaterThanOrEqual(5);
    for (const file of views) {
      const source = readFileSync(join(dir, file), 'utf8');
      for (const banned of ['dangerouslySetInnerHTML', 'innerHTML', 'react-markdown', 'runs/Markdown', '<Markdown', 'markdown-it', 'remark', 'linkify', 'autolink']) {
        expect(source).not.toContain(banned);
      }
      for (const [, expr] of source.matchAll(/href=\{([^}]*)\}/g)) {
        expect(expr).toMatch(/^(runUrl|investigationUrl|targetUrl|searchUrl)\(|^`#\/cyber\/|^BOARD_URL$/);
      }
    }
  });

  it('builds Board URLs under #/cyber/board and encodes event IDs as one segment', () => {
    expect(BOARD_URL).toBe('#/cyber/board');
    expect(investigationUrl(INV)).toBe(`#/cyber/board/${INV}`);
    expect(investigationUrl(INV, 'timeline', `i:${INV}:1:4`)).toBe(`#/cyber/board/${INV}/timeline/i%3A${INV}%3A1%3A4`);
    expect(searchUrl({ q: 'wordpress' })).toBe('#/cyber/board/search?q=wordpress');
    expect(searchUrlFor({ q: 'x', kind: 'note' })).toBe('#/cyber/board/search?q=x&kind=note');
  });

  it('formats task events as single lines of plain text', () => {
    const task = ev(20, 'task_created', { thread_id: `i:${INV}:1:20`, data: { title: 'Check the login form', labels: { area: 'auth', tool: 'strix' }, depends_on: [`i:${INV}:1:3`] } });
    const context = { tasks: [task] };
    expect(kindLabel('task_created')).toBe('Task');
    expect(kindLabel('task_claimed')).toBe('Task claimed');
    expect(kindLabel('task_released')).toBe('Task released');
    expect(kindLabel('task_completed')).toBe('Task finished');
    expect(eventSummary(task, context)).toBe('Check the login form · area=auth, tool=strix · after task #3');
    expect(eventSummary(ev(21, 'task_created', { data: { title: 'Bare' } }))).toBe('Bare');
    const claimed = eventSummary(ev(21, 'task_claimed', { data: { task: task.id, lease_until: '2026-11-19T12:15:00Z', renewal: false } }), context);
    expect(claimed).toMatch(/^Claimed task "Check the login form" until \S/);
    expect(claimed).not.toContain('2026-11-19T12:15:00Z');
    expect(eventSummary(ev(22, 'task_claimed', { data: { task: task.id, lease_until: 'soon', renewal: true } }), context)).toBe('Renewed task "Check the login form" until soon');
    expect(eventSummary(ev(23, 'task_released', { data: { task: task.id } }), context)).toBe('Released task "Check the login form"; it is ready again');
    expect(eventSummary(ev(24, 'task_completed', { data: { task: task.id, outcome: 'done' } }), context)).toBe('Done: task "Check the login form"');
    expect(eventSummary(ev(25, 'task_completed', { data: { task: `i:${INV}:1:99`, outcome: 'failed' } }), context)).toBe('Failed: task #99');
    expect(eventSummary(ev(26, 'task_created', { data: { title: '<b>x</b>', labels: ['not', 'a', 'map'] } }))).toBe('<b>x</b>');
  });

  it('parses search queries and groups results cleanly', () => {
    expect(parseSearch('site:Shop.example.com ')).toEqual({ target: 'site:Shop.example.com' });
    expect(parseSearch('Product:wordpress')).toEqual({ target: 'product:wordpress' });
    expect(parseSearch('https://shop.example.com')).toEqual({ q: 'https://shop.example.com' });
    expect(parseSearch('wordpress')).toEqual({ q: 'wordpress' });
    expect(parseSearch('site:')).toEqual({ q: 'site:' });

    const hit = (seq, investigation = INV) => ({ investigation, event: ev(seq, 'note', { body: 'x' }) });
    const result = searchSections({
      query: 'wordpress',
      resolved: [{
        target: { type: 'product', value: 'wordpress' },
        targets: [],
        direct: { hits: [hit(1)], next: null },
        related: { hits: [{ hit: hit(2), path: [], version_matched: true }], more_not_shown: 3 },
        proposed: [{ link: 'relation', rel: 'uses_product' }],
        same_domain: [],
      }, {
        target: { type: 'repository', value: 'github.com/wordpress/wordpress' },
        targets: [], direct: { hits: [] }, related: { hits: [] }, proposed: [], same_domain: [],
      }],
      text_mentions: { hits: [hit(5)], next: null },
      coverage: null,
    });
    expect(GROUPS.map(g => g.label)).toEqual(['Direct', 'Related', 'Proposed links', 'Text mentions']);
    expect(result.resolved.length).toBe(2);
    expect(result.resolved[0].groups.map(g => g.id)).toEqual(['direct', 'related', 'proposed']);
    expect(result.resolved[0].key).toBe('product:wordpress');
    expect(result.resolved[0].groups[1].more).toBe(3);
    expect(result.resolved[1].groups.every(g => g.hits.length === 0)).toBe(true);
    expect(result.text.id).toBe('text');
    expect(result.text.note).toMatch(/^Unlinked/);
    expect(result.empty).toBe(false);

    const coverage = [{ investigation: INV, last_seq: 12, indexed_events: 12, capture_gaps: ['strix history unreadable'], orphaned_lines: 0, torn_segments: [] }];
    const empty = searchSections({ query: 'nothing', resolved: [], text_mentions: { hits: [] }, coverage });
    expect(empty.empty).toBe(true);
    expect(empty.coverage).toEqual(coverage);
    expect(searchSections(null).empty).toBe(true);

    const related = {
      path: [{ relation: 'uses_product', from: { type: 'site', value: 'a.example' }, to: { type: 'product', value: 'wordpress' }, confirmed_by: `i:${INV}:1:9`, investigation: INV, version: '6.4' }],
      path_version: '6.4', hit_version: null, version_matched: false,
    };
    expect(pathSteps(related)).toEqual([{ from: 'site:a.example', relation: 'uses product', to: 'product:wordpress', confirmedBy: `i:${INV}:1:9`, investigation: INV, version: '6.4' }]);
    expect(versionNote(related)).toBe('version not matched');
    expect(versionNote({ ...related, version_matched: true, hit_version: '6.4' })).toBe('version 6.4');
  });

  it('describes errors, mirror/gate status, capture coverage, and run requests', () => {
    const e = (status, message, body) => new LedgerError(status, message, body);
    expect(describeError(e(404, 'Not found'), 'investigation').text).toBe('No such investigation, or it is not yours.');
    const ro = describeError(e(409, "the board is read-only: waiting for the sidecar's restore status"));
    expect(ro.readOnly).toBe(true);
    expect(ro.text).toBe("The board is read-only: waiting for the sidecar's restore status. Nothing was written.");
    expect(describeError(e(409, 'That target is already in this investigation')).text).toBe('That target is already in this investigation');
    expect(describeError(e(413, 'The body is too large')).text).toMatch(/^Too large\. The body is too large A request body is at most 8 KiB/);
    expect(describeError(e(429, 'budget spent')).text).toMatch(/^The write budget is spent/);
    expect(describeError(e(503, 'The board is not available: disk')).text).toBe('The board is not available: disk');
    expect(describeError(e(503, '')).text).toBe('The board is not available.');
    expect(describeError(e(507, 'quota')).text).toMatch(/^The board is full/);
    expect(describeError(e(0, 'network down')).text).toMatch(/could not be reached/);
    expect(isLocalAnswer(e(404, 'Not found'))).toBe(true);
    expect(isLocalAnswer(e(503, 'x'))).toBe(false);

    expect(mirrorLine(null).text).toBe('Mirror status unknown');
    expect(mirrorLine({ last_seq: 12, mirrored_through_seq: null }).text).toBe('Mirror status unknown');
    expect(mirrorLine({ last_seq: 12, mirrored_through_seq: 10 })).toEqual({ known: true, text: 'Mirrored through #10 of #12', behind: 2 });
    expect(gateLine({ gate: { state: 'writable', epoch: 2 } }).text).toBe('Writable · epoch 2');
    expect(gateLine({ gate: { state: 'read_only', reason: 'waiting' } }).text).toBe('Read-only: waiting');
    expect(gateLine(null).writable).toBe(false);

    const merged = mergeEvents([ev(2, 'note'), ev(1, 'note')], [ev(3, 'note'), ev(2, 'note', { body: 'again' })]);
    expect(merged.map(x => x.seq)).toEqual([1, 2, 3]);
    const cov = captureCoverage([
      ev(1, 'tool_call', { data: { source: 'strix', content_state: 'summarised' } }),
      ev(2, 'tool_call', { data: { source: 'strix', content_state: 'withheld' } }),
      ev(3, 'tool_call', { data: { source: 'glitch', content_state: 'summarised' } }),
      ev(4, 'capture_gap', { data: { reason: 'no history' } }),
    ]);
    expect(cov.sources).toEqual([{ source: 'glitch', calls: 1, withheld: 0 }, { source: 'strix', calls: 2, withheld: 1 }]);
    expect(cov.gaps.length).toBe(1);

    const targets = [{ id: 't1', type: 'site', value: 'shop.example.com' }, { id: 't2', type: 'product', value: 'wordpress' }];
    const relation = ev(5, 'target_relation', { data: { relation: 'uses_product', from: 't1', to: 't2', state: 'proposed', version: '6.4' } });
    expect(eventSummary(relation, { targets })).toBe('site:shop.example.com uses product product:wordpress 6.4 · proposed');
    const findings = [{ id: 'f1', title: 'SQLi' }];
    expect(eventSummary(ev(6, 'finding_status_proposed', { data: { finding: 'f1', status: 'reproduced' } }), { findings })).toBe('Proposes reproduced for "SQLi"');
    expect(eventSummary(ev(7, 'agent_attached', { data: { label: 'Mythos', role: 'reviewer', evidence: false, expires_at: 'x' } }))).toMatch(/\(declared\)/);

    expect(staleReason('detached')).toMatch(/detached/);
    expect(staleReason('expired')).toMatch(/expired/);
    expect(staleReason('older_epoch')).toMatch(/older history/);
    expect(requestInvestigation(`inst-1:${INV}:1:8`)).toBe(INV);
    expect(requestInvestigation('nonsense')).toBe('');
    expect(kindLabel('run_request')).toBe('Run request');
    expect(eventSummary(ev(8, 'run_request', { data: { harness: 'strix', target: 'https://shop.example.com/', mode: 'quick' } }))).toBe(
      'Proposes a strix run (quick) on https://shop.example.com/',
    );
    expect(eventSummary(ev(9, 'run_request_decided', { data: { request: `i:${INV}:1:8`, decision: 'approved', run_id: 'abcdef0123456789' } }))).toBe(
      'Approved request #8, run abcdef01',
    );
    expect(eventSummary(ev(10, 'run_request_decided', { data: { request: `i:${INV}:1:8`, decision: 'rejected' } }))).toBe('Rejected request #8');
    expect(Object.keys(RUN_REQUEST_STATE)).toEqual(['pending', 'approved', 'rejected', 'stale']);
    const sorted = sortRunRequests([
      { event_id: 'a', state: 'approved', at: '2026-11-13T10:00:00Z' },
      { event_id: 'b', state: 'pending', at: '2026-11-13T09:00:00Z' },
      { event_id: 'c', state: 'stale', at: '2026-11-13T11:00:00Z' },
    ]);
    expect(sorted.map(r => r.event_id)).toEqual(['b', 'c', 'a']);
    expect(typedHost(' Shop.Example.com. ')).toBe('shop.example.com');
    expect(typedHost('bücher.example')).toBe('xn--bcher-kva.example');
    for (const bad of ['https://shop.example.com', 'shop.example.com/x', 'shop.example.com:443', 'a b', 'u@shop.example.com', '']) {
      expect(typedHost(bad)).toBe('');
    }
  });
});
