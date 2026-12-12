const cell = value => String(value ?? '').replace(/\\/g, '\\\\').replace(/\|/g, '\\|').replace(/[`*_[\]<>]/g, c => `\\${c}`).replace(/\s+/g, ' ').trim().slice(0, 160);

export function upgradeMarkdown(plan, limit = Infinity) {
  const upgrades = Array.isArray(plan?.upgrades) ? plan.upgrades.filter(u => u && typeof u === 'object') : [];
  const unfixed = Array.isArray(plan?.unfixed) ? plan.unfixed.filter(u => u && typeof u === 'object') : [];
  let out = upgrades.length
    ? '| Package | Installed | Upgrade to at least | Fixes | Worst |\n| --- | --- | --- | --- | --- |\n'
      + upgrades.slice(0, limit).map(u => `| ${cell(u.package)} | ${cell(u.installed)} | ${cell(u.fixed)} | ${Array.isArray(u.advisories) ? u.advisories.length : 0} | ${cell(u.severity).replace(/^./, c => c.toUpperCase())} |`).join('\n') + '\n'
    : 'Nothing to upgrade: no vulnerability found has a published fix.\n';
  if (upgrades.length > limit) out += `\n${upgrades.length - limit} more in imagescan-upgrades.json.\n`;
  if (unfixed.length) {
    out += `\n**No fix published yet:** ${unfixed.slice(0, 20).map(u => `${cell(u.package)} (${Array.isArray(u.advisories) ? u.advisories.length : 0})`).join(', ')}${unfixed.length > 20 ? ` and ${unfixed.length - 20} more` : ''}\n`;
  }
  return out;
}
