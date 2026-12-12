import { describe, expect, it } from 'vitest';
import { upgradeMarkdown } from './upgrades.js';

describe('imagescan upgradeMarkdown', () => {
  it('renders a table of escaped cells, most severe first', () => {
    const plan = {
      upgrades: [
        { package: 'tar', installed: '4.4.19', fixed: '5.0.10', advisories: ['CVE-1', 'CVE-2'], severity: 'critical' },
        { package: 'evil|<img src=x>`[x](javascript:y)`', installed: '1\n2', fixed: '2', advisories: 'nope', severity: 'high' },
        null,
      ],
      unfixed: [{ package: 'busybox', advisories: ['CVE-3'] }],
    };
    const text = upgradeMarkdown(plan);
    expect(text).toMatch(/^\| Package \| Installed \| Upgrade to at least \| Fixes \| Worst \|/);
    expect(text).toMatch(/\| tar \| 4\.4\.19 \| 5\.0\.10 \| 2 \| Critical \|/);
    expect(text).toMatch(/\| evil\\\|\\<img src=x\\>\\`\\\[x\\\]\(javascript:y\)\\` \| 1 2 \| 2 \| 0 \| High \|/);
    expect(text).toMatch(/No fix published yet:\*\* busybox \(1\)/);
    expect(upgradeMarkdown(plan, 1)).toMatch(/1 more in imagescan-upgrades\.json/);
    expect(upgradeMarkdown({})).toMatch(/Nothing to upgrade/);
    expect(upgradeMarkdown(null)).toMatch(/Nothing to upgrade/);
  });
});
