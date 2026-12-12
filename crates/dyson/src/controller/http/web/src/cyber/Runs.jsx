import React from 'react';
import { EmptyState, PageHeader, SegmentedControl } from 'dyson-common-ui';
import { ACTIVE, runStatus, ago, duration, stamp } from './api.js';
import { toolUi } from './tools/registry.js';
import { runUrl } from './runs/RunViews.jsx';

// `#/cyber/runs`: every run in this VM, whoever started it, newest first,
// with a tool filter. Each row opens the run's own page.
export function RunsPage({ runs, harnesses }) {
  const [tool, setTool] = React.useState('all');
  const tools = harnesses || [];
  const shown = (runs || []).filter(r => tool === 'all' || r.harness === tool);
  const label = id => tools.find(h => h.id === id)?.label || id;
  return (
    <div className="glitch-runs-page">
      <PageHeader eyebrow="Cyber" title="Runs"
        description="Every run in this VM, started by Dyson or by hand. Output and reports stay in the workspace, mirrored to Swarm."/>
      <div className="glitch-runs-bar">
        <SegmentedControl label="Tool" value={tool} onChange={setTool}
          options={[['all', 'All'], ...tools.map(h => [h.id, h.label])]}/>
        <span className="glitch-quiet">{shown.length} run{shown.length === 1 ? '' : 's'}</span>
        {tools.some(h => h.id === 'report') ? <a className="btn btn-sm" href="#/cyber/tools/report?compose=1">Write report</a> : null}
      </div>
      {runs && !shown.length ? <div className="glitch-card"><EmptyState glyph="⌁" title="No runs yet">Ask Dyson in Conversations, or open a tool to run it by hand.</EmptyState></div> : (
        <ul className="glitch-rows glitch-card glitch-runs-list">
          {shown.map(run => {
            const [status, tone] = runStatus(run);
            const { Mark } = toolUi(tools.find(h => h.id === run.harness) || { ui: run.harness });
            return (
              <li key={run.id}>
                <a href={runUrl(run.id)} title={run.target}>
                  <span className={`glitch-pip tone-${tone} ${ACTIVE.has(run.status) ? 'pulse' : ''}`} aria-hidden="true"/>
                  <span className="glitch-row-text">
                    <strong className="glitch-mono">{run.target}</strong>
                    <small>
                      <span className={`tone-${tone}`}>{status}</span>
                      <span className="glitch-row-tool">{Mark ? <Mark size={12}/> : null}{label(run.harness)}</span>
                      <span>{run.mode}</span>
                      <span className={run.session ? 'glitch-by-glitch' : ''}>{run.request_event ? 'from a companion\'s request' : run.session ? 'by agent' : 'by hand'}</span>
                      <span title={stamp(run.started_at)}>{ago(run.started_at)}</span>
                      <span>{duration(run)}</span>
                    </small>
                  </span>
                </a>
              </li>
            );
          })}
        </ul>
      )}
    </div>
  );
}
