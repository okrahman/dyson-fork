import React from 'react';
import MarkdownIt from 'markdown-it';

// Reports are untrusted tool output. Render through Dyson's markdown-it with
// raw HTML disabled, images replaced by their alt text (nothing is ever
// fetched), and only http(s) links kept (new tab, no opener/referrer).
export const MAX_REPORT_MARKDOWN = 1024 * 1024;

function safeHttpUrl(raw) {
  const value = String(raw || '').trim();
  if (!/^https?:\/\//i.test(value)) return null;
  try {
    const parsed = new URL(value);
    if (parsed.protocol !== 'http:' && parsed.protocol !== 'https:') return null;
    return parsed.href;
  } catch {
    return null;
  }
}

const md = new MarkdownIt({
  html: false,
  breaks: false,
  linkify: false,
  typographer: false,
});

md.validateLink = url => safeHttpUrl(url) !== null;

const defaultLinkOpen = md.renderer.rules.link_open
  || ((tokens, idx, options, env, self) => self.renderToken(tokens, idx, options));

md.renderer.rules.link_open = (tokens, idx, options, env, self) => {
  const token = tokens[idx];
  const href = safeHttpUrl(token.attrGet('href'));
  if (!href) {
    token.tag = 'span';
    token.attrs = [];
    return self.renderToken(tokens, idx, options);
  }
  token.attrSet('href', href);
  token.attrSet('target', '_blank');
  token.attrSet('rel', 'noopener noreferrer nofollow');
  return defaultLinkOpen(tokens, idx, options, env, self);
};

// Every image — remote or same-origin — renders as its escaped alt text so
// untrusted reports can never trigger a network request or embed an <img>.
md.renderer.rules.image = (tokens, idx, options, env, self) => {
  const alt = self.renderInlineAsText(tokens[idx].children || [], options, env);
  if (!alt) return '';
  return `<span class="glitch-md-img">[${md.utils.escapeHtml(alt)}]</span>`;
};

export function renderReportMarkdown(source) {
  const text = typeof source === 'string' ? source : String(source || '');
  if (!text) return '';
  const capped = text.length > MAX_REPORT_MARKDOWN ? text.slice(0, MAX_REPORT_MARKDOWN) : text;
  return md.render(capped);
}

export const Markdown = React.memo(function Markdown({ source }) {
  const html = React.useMemo(() => renderReportMarkdown(source), [source]);
  // Sanitised output from markdown-it (html:false, images -> alt text, http(s) links only).
  return <div className="glitch-md" dangerouslySetInnerHTML={{ __html: html }}/>;
});
