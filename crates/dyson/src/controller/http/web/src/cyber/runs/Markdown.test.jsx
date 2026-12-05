import React from 'react';
import { afterEach, describe, expect, it } from 'vitest';
import { cleanup, render } from '@testing-library/react';
import { MAX_REPORT_MARKDOWN, Markdown, renderReportMarkdown } from './Markdown.jsx';

afterEach(cleanup);

describe('Cyber report Markdown renderer', () => {
  it('escapes raw HTML tags instead of rendering them', () => {
    const { container } = render(
      <Markdown source={'Hello <script>alert(1)</script><img src=x onerror=alert(2)><iframe src="https://evil.example"></iframe>'} />,
    );
    expect(container.querySelector('script')).toBeNull();
    expect(container.querySelector('img')).toBeNull();
    expect(container.querySelector('iframe')).toBeNull();
    expect(container.textContent).toContain('<script>alert(1)</script>');
    expect(container.textContent).toContain('<img src=x onerror=alert(2)>');
  });

  it('replaces every Markdown image with its escaped alt text and never renders <img>', () => {
    const { container } = render(
      <Markdown source={'![proof screenshot](https://evil.example/track.png) ![](/same-origin.png) ![<b>tag</b>](https://a.test/b.gif)'} />,
    );
    expect(container.querySelectorAll('img')).toHaveLength(0);
    const spans = [...container.querySelectorAll('.glitch-md-img')].map(el => el.textContent);
    expect(spans).toEqual(['[proof screenshot]', '[<b>tag</b>]']);
    expect(container.querySelector('b')).toBeNull();
  });

  it('allows only http(s) links and drops javascript:, data:, relative, and protocol-relative links', () => {
    const { container } = render(
      <Markdown source={[
        '[good https](https://example.com/a)',
        '[good http](http://example.com/b)',
        '[bad js](javascript:alert(1))',
        '[bad data](data:text/html,<script>alert(1)</script>)',
        '[bad proto](//evil.example/c)',
        '[bad rel](/api/cyber/runs)',
      ].join('\n\n')} />,
    );
    const links = [...container.querySelectorAll('a')];
    expect(links.map(a => a.getAttribute('href'))).toEqual([
      'https://example.com/a',
      'http://example.com/b',
    ]);
    for (const a of links) {
      expect(a.getAttribute('target')).toBe('_blank');
      expect(a.getAttribute('rel')).toBe('noopener noreferrer nofollow');
    }
    expect(container.textContent).toContain('bad js');
    expect(container.textContent).toContain('bad rel');
  });

  it('renders GFM tables and enforces the 1 MiB cap', () => {
    const tableHtml = renderReportMarkdown('| A | B |\n| --- | --- |\n| 1 | 2 |');
    expect(tableHtml).toContain('<table>');
    expect(tableHtml).toContain('<td>1</td>');

    const huge = `${'a'.repeat(MAX_REPORT_MARKDOWN)}TRAILING_MARKER_SHOULD_BE_DROPPED`;
    const rendered = renderReportMarkdown(huge);
    expect(rendered).not.toContain('TRAILING_MARKER_SHOULD_BE_DROPPED');
  });
});
