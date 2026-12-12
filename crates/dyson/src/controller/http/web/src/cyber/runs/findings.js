// Turns a run's report files into one findings list, whatever the tool.
// Strix writes strix_runs/<run>/vulnerabilities.json (and a Markdown file per
// finding beside it); Mantis exports mantis/findings.jsonl; every other tool
// writes Glitch's own glitch-findings.json. Anything else has no structured
// findings and is read through its report files.
// Every value is untrusted tool output: it is only ever rendered as text or
// through <Markdown>, never as HTML.
import { api, fileUrl } from '../api.js';

export const SEVERITIES = ['critical', 'high', 'medium', 'low', 'info'];
export const SEVERITY_LABEL = { critical: 'Critical', high: 'High', medium: 'Medium', low: 'Low', info: 'Info' };

// Mantis statuses that mean the reviewer set the finding aside.
const SET_ASIDE = new Set(['false_positive', 'false-positive', 'duplicate', 'wontfix', 'won\'t fix', 'rejected', 'fixed', 'suppressed', 'invalid', 'not_a_bug']);

function severity(value) {
  const s = String(value || '').trim().toLowerCase();
  if (s === 'informational' || s === 'none') return 'info';
  return SEVERITIES.includes(s) ? s : 'info';
}

const text = value => (value === undefined || value === null ? '' : String(value).trim());

function section(title, body) {
  const value = text(body);
  return value ? `### ${title}\n\n${value}\n\n` : '';
}

// The longest backtick run inside `code` plus one, so code cannot close it.
function fence(code) {
  const longest = Math.max(2, ...(code.match(/`+/g) || []).map(run => run.length));
  return '`'.repeat(longest + 1);
}

function codeBlock(raw) {
  const value = text(raw);
  if (!value) return '';
  const fenced = /^```([^\n`]*)\n([\s\S]*?)\n?```$/.exec(value);
  const [language, code] = fenced ? [fenced[1].trim().split(/\s+/)[0] || '', fenced[2]] : ['', value];
  const f = fence(code);
  return `${f}${language}\n${code}\n${f}\n\n`;
}

function strixFinding(v, dir) {
  const locations = Array.isArray(v.code_locations) ? v.code_locations : [];
  const where = text(v.endpoint) ? `${text(v.method) ? `${text(v.method)} ` : ''}${text(v.endpoint)}`
    : locations[0]?.file ? `${locations[0].file}${locations[0].start_line ? `:${locations[0].start_line}` : ''}` : text(v.target);
  const code = locations.map((loc, i) => {
    const lines = loc.start_line ? `:${loc.start_line}${loc.end_line && loc.end_line !== loc.start_line ? `-${loc.end_line}` : ''}` : '';
    let out = `**Location ${i + 1}:** \`${text(loc.file) || 'unknown'}${lines}\`${loc.label ? ` — ${text(loc.label)}` : ''}\n\n`;
    if (loc.snippet) out += codeBlock(loc.snippet);
    if (loc.fix_before || loc.fix_after) {
      const diff = [...text(loc.fix_before).split('\n').filter(Boolean).map(l => `- ${l}`), ...text(loc.fix_after).split('\n').filter(Boolean).map(l => `+ ${l}`)].join('\n');
      out += codeBlock('```diff\n' + diff + '\n```');
    }
    return out;
  }).join('');
  const body = section('Description', v.description)
    + section('Impact', v.impact)
    + section('Evidence', v.evidence)
    + (v.poc_description || v.poc_script_code ? `### Proof of concept\n\n${text(v.poc_description) ? `${text(v.poc_description)}\n\n` : ''}${codeBlock(v.poc_script_code)}` : '')
    + section('Technical analysis', v.technical_analysis)
    + (code ? `### Code\n\n${code}` : '')
    + section('Remediation', v.remediation_steps)
    + section('Fix verification', v.fix_verification)
    + section('Counterevidence', v.counterevidence)
    + section('Confidence rationale', v.confidence_rationale)
    + section('Assumptions', v.assumptions);
  const id = text(v.id);
  return {
    key: id || text(v.title),
    id,
    title: text(v.title) || 'Untitled finding',
    severity: severity(v.severity),
    where,
    target: text(v.target),
    facts: [
      ['CWE', text(v.cwe)], ['CVE', text(v.cve)], ['CVSS', text(v.cvss)],
      ['Confidence', text(v.confidence) && text(v.confidence)[0].toUpperCase() + text(v.confidence).slice(1)],
      ['Fix effort', text(v.fix_effort)], ['Found', text(v.timestamp) && new Date(v.timestamp).toLocaleString([], { dateStyle: 'medium', timeStyle: 'short' })],
    ].filter(([, value]) => value && value !== 'Invalid Date'),
    body: body || '_No details were recorded._',
    file: id ? `${dir}vulnerabilities/${id}.md` : '',
  };
}

function mantisFinding(f, index) {
  const status = text(f.status).toLowerCase();
  const where = text(f.filepath) ? `${text(f.filepath)}${text(f.line_numbers) ? `:${text(f.line_numbers)}` : ''}` : '';
  return {
    key: text(f.id) || `m${index + 1}`,
    id: text(f.id),
    title: text(f.title) || 'Untitled finding',
    severity: severity(f.severity),
    where,
    status,
    setAside: SET_ASIDE.has(status),
    facts: [['CWE', text(f.cwe)], ['Status', status.replace(/[_-]/g, ' ')], ['Category', text(f.category)]].filter(([, value]) => value),
    body: (section('Description', f.description) + section('Impact', f.impact) + section('Remediation', f.remediation)) || '_No details were recorded._',
    file: '',
  };
}

function glitchFinding(f, index) {
  const references = (Array.isArray(f.references) ? f.references : []).map(text).filter(Boolean).slice(0, 20);
  const body = section('Description', f.description)
    + section('Impact', f.impact)
    + (text(f.evidence) ? `### Evidence\n\n${codeBlock(f.evidence)}` : '')
    + section('Remediation', f.remediation)
    + (references.length ? `### References\n\n${references.map(r => `- ${r}`).join('\n')}\n\n` : '');
  return {
    key: text(f.id) || `g${index + 1}`,
    id: text(f.id),
    title: text(f.title) || 'Untitled finding',
    severity: severity(f.severity),
    where: text(f.location),
    facts: [['Found by', text(f.source)], ['Category', text(f.category)], ['CWE', text(f.cwe)], ['CVE', text(f.cve)]].filter(([, value]) => value),
    body: body || '_No details were recorded._',
    file: '',
  };
}

const rank = f => SEVERITIES.indexOf(f.severity) * 2 + (f.setAside ? 20 : 0);

/** The run's findings and its main report.
 * `findings` is null when the tool wrote no structured findings file. */
export async function loadFindings(runId, files) {
  const strix = files.filter(f => /(^|\/)vulnerabilities\.json$/.test(f));
  const mantis = files.filter(f => /(^|\/)findings\.jsonl$/.test(f));
  const glitch = files.filter(f => f === 'glitch-findings.json');
  let findings = null;
  if (strix.length || mantis.length || glitch.length) {
    findings = [];
    for (const file of strix) {
      const dir = file.slice(0, file.length - 'vulnerabilities.json'.length);
      try {
        const list = JSON.parse(await api(fileUrl(runId, file)));
        if (Array.isArray(list)) findings.push(...list.filter(v => v && typeof v === 'object').map(v => strixFinding(v, dir)));
      } catch { /* a report written mid-read: the next poll gets it */ }
    }
    for (const file of mantis) {
      const lines = String(await api(fileUrl(runId, file)).catch(() => '')).split('\n');
      lines.forEach(line => {
        try {
          const f = JSON.parse(line);
          if (f && typeof f === 'object') findings.push(mantisFinding(f, findings.length));
        } catch { /* not a finding */ }
      });
    }
    for (const file of glitch) {
      try {
        const list = JSON.parse(await api(fileUrl(runId, file)))?.findings;
        if (Array.isArray(list)) list.filter(f => f && typeof f === 'object').forEach(f => findings.push(glitchFinding(f, findings.length)));
      } catch { /* written mid-read: the next poll gets it */ }
    }
    findings.sort((a, b) => rank(a) - rank(b));
  }
  return { findings, report: mainReport(files) };
}

/** The run's headline report: Strix's executive report, Mantis's summary,
 * the Report tool's report.md, else the first Markdown file. */
export function mainReport(files) {
  return files.find(f => /(^|\/)penetration_test_report\.md$/.test(f))
    || files.find(f => f === 'findings.md')
    || files.find(f => f === 'report.md')
    || files.find(f => f.endsWith('.md') && !/\/vulnerabilities\//.test(f))
    || '';
}

export function counts(findings) {
  const out = Object.fromEntries(SEVERITIES.map(s => [s, 0]));
  for (const f of findings || []) if (!f.setAside) out[f.severity] += 1;
  return out;
}

export function findingMarkdown(f) {
  const facts = [f.where && `**Location:** \`${f.where}\``, ...f.facts.map(([k, v]) => `**${k}:** ${v}`)].filter(Boolean).join('  \n');
  return `# [${SEVERITY_LABEL[f.severity]}] ${f.title}\n\n${facts}\n\n${f.body.replace(/^### /gm, '## ')}`;
}
