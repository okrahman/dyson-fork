import { describe, expect, it } from 'vitest';
import { readdirSync, readFileSync } from 'node:fs';
import { join, resolve } from 'node:path';

function walk(dir, out = []) {
  for (const entry of readdirSync(dir, { withFileTypes: true })) {
    const full = join(dir, entry.name);
    if (entry.isDirectory()) walk(full, out);
    else if (/\.(js|jsx)$/.test(entry.name) && !entry.name.includes('.test.')) out.push(full);
  }
  return out;
}

describe('cyber UI static guards', () => {
  const root = resolve(process.cwd(), 'src/cyber');
  const files = walk(root);

  it('never calls native alert(), confirm(), or prompt()', () => {
    expect(files.length).toBeGreaterThan(15);
    const NATIVE = /(?:\bwindow\.|(?<![\w.]))(?:alert|confirm|prompt)\s*\(/;
    const bad = [];
    for (const file of files) {
      readFileSync(file, 'utf8').split('\n').forEach((line, i) => {
        if (NATIVE.test(line) && !/\b(?:function|async function)\s+(?:alert|confirm|prompt)\b/.test(line)) {
          bad.push(`${file}:${i + 1}: ${line.trim()}`);
        }
      });
    }
    expect(bad).toEqual([]);
  });

  it('never sends the removed X-Glitch header', () => {
    const bad = [];
    for (const file of files) {
      const src = readFileSync(file, 'utf8');
      if (/['"]X-Glitch['"]/i.test(src)) bad.push(file);
    }
    expect(bad).toEqual([]);
  });

  it('only uses dangerouslySetInnerHTML in the sanitised report Markdown renderer', () => {
    const uses = [];
    for (const file of files) {
      const src = readFileSync(file, 'utf8');
      if (src.includes('dangerouslySetInnerHTML')) uses.push(file);
    }
    expect(uses).toHaveLength(1);
    expect(uses[0]).toMatch(/runs[/\\]Markdown\.jsx$/);
  });
});
