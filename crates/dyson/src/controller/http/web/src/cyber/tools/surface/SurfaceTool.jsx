import React from 'react';
import { EmptyState, PageHeader, SegmentedControl } from 'dyson-common-ui';
import { ACTIVE, api, fileUrl } from '../../api.js';
import { BoundaryFields, engagementFor, useBoundaryDraft } from '../strix/BoundaryFields.jsx';
import { HandRunNote, Icon, RunWorkspace, Status, runUrl, startRun } from '../../runs/RunViews.jsx';
import { SurfaceMark } from './SurfaceMark.jsx';
import { boundaryRun, mapHref, probeHost, readMap, strixHref, surfaceHref } from './surface.js';

const MODES = [['passive', 'Passive'], ['probe', 'Probe']];
const MODE_HINT = {
  passive: 'Subdomains from public sources. Nothing is sent to the domain\'s hosts.',
  probe: 'Ports, web services and a crawl of one host, within its engagement boundary.',
};

const ENFORCEMENT = 'Surface map gives each scanner this rate as its own limit, one request at a time, and Dyson stops the run at the time limit. Exclusions are not enforced; supervise the run.';

function SurfaceForm({ harness, runs, busy, draft, target: initialTarget, mode: initialMode, onStarted, onError, filing }) {
  const [target, setTarget] = React.useState(initialTarget || '');
  const [mode, setMode] = React.useState(initialMode === 'probe' ? 'probe' : 'passive');
  const [starting, setStarting] = React.useState(false);
  const targetRef = React.useRef(null);
  const host = mode === 'probe' ? probeHost(target) : '';
  const source = (host && draft?.params?.engagement?.in_scope_host === host ? draft : null) || boundaryRun(runs, host);
  const boundary = useBoundaryDraft(source);

  React.useEffect(() => {
    if (!draft) return;
    setTarget(draft.target); setMode(draft.mode === 'probe' ? 'probe' : 'passive');
    boundary.reset();
    targetRef.current?.focus();
  }, [draft]);
  React.useEffect(() => { boundary.setAllowed(false); }, [host]);

  async function submit(event) {
    event.preventDefault();
    if (busy || starting) return;
    setStarting(true);
    try {
      const body = { target, mode };
      if (mode === 'probe') body.engagement = engagementFor(host, boundary);
      const run = await startRun(harness, filing, body);
      setTarget('');
      boundary.reset();
      onStarted(run.id);
    } catch (err) { onError(err.message); }
    finally { setStarting(false); }
  }

  return (
    <form className="glitch-form" onSubmit={submit}
      onKeyDown={e => { if (e.key === 'Enter' && (e.metaKey || e.ctrlKey)) submit(e); }}>
      <div className="glitch-field">
        <span>Mode</span>
        <SegmentedControl label="Mode" value={mode} onChange={setMode} options={MODES} className="glitch-seg"/>
        <small>{MODE_HINT[mode]}</small>
      </div>
      <label className="glitch-field">{mode === 'probe' ? 'Host' : 'Domain'}
        <input ref={targetRef} autoFocus value={target} required maxLength={2048}
          onChange={e => setTarget(e.target.value)}
          placeholder={mode === 'probe' ? 'app.example.com or https://app.example.com:8443/' : 'example.com'}
          autoComplete="off" spellCheck="false"/>
        <small>{mode === 'probe' ? 'One host, or an http(s) URL on it. Only this host is touched.' : 'A domain name, without a scheme or path.'}</small>
      </label>
      {mode === 'probe' ? <fieldset className="glitch-engagement">
        <legend>Engagement boundary</legend>
        <BoundaryFields host={host} draft={boundary} enforcement={ENFORCEMENT} rateNote="Each scanner keeps to this rate."/>
      </fieldset> : null}
      <button className="btn btn-primary glitch-start" type="submit" disabled={Boolean(busy) || starting} title="Ctrl/⌘ + Enter">
        {starting ? 'Starting…' : busy ? busy : mode === 'probe' ? 'Start probe' : 'Start map'}<kbd>⌘↵</kbd>
      </button>
      <small className="glitch-footnote">{mode === 'probe' ? 'Probe hosts you own or have permission to assess.' : 'Public sources only: names never published are not found.'}</small>
    </form>
  );
}

export function SurfaceRunActions({ run }) {
  return <a className="btn btn-primary" href={mapHref(run.id)}>Surface map</a>;
}

function HostActions({ host, url }) {
  const strix = strixHref(url || host);
  return (
    <span className="glitch-inline">
      {probeHost(host) ? <a className="btn btn-sm" href={surfaceHref('probe', host)}>Probe</a> : null}
      {strix ? <a className="btn btn-sm" href={strix}>Scan with Strix</a> : null}
    </span>
  );
}

function Filter({ value, onChange, label }) {
  return <input type="search" value={value} onChange={e => onChange(e.target.value)} placeholder={label} aria-label={label}/>;
}

const SHOWN = 500;

function PassiveMap({ map }) {
  const [query, setQuery] = React.useState('');
  const q = query.trim().toLowerCase();
  const hosts = map.hosts.filter(h => !q || h.host.includes(q) || (h.addresses || []).some(a => a.includes(q)));
  const resolved = map.hosts.filter(h => h.addresses?.length).length;
  return (
    <>
      <p>{map.hosts.length} host names under <code>{map.target}</code> from public sources; {resolved} resolve. Nothing was sent to these hosts. Probing one needs its engagement boundary.</p>
      <h2>Hosts</h2>
      {map.hosts.length > 20 ? <Filter value={query} onChange={setQuery} label="Filter hosts"/> : null}
      {hosts.length ? (
        <table>
          <thead><tr><th>Host</th><th>Addresses</th><th>Sources</th><th/></tr></thead>
          <tbody>
            {hosts.slice(0, SHOWN).map(h => (
              <tr key={h.host}>
                <td><code>{h.host}</code></td>
                <td>{h.addresses === null ? 'not resolved' : h.addresses.length ? h.addresses.join(', ') : 'does not resolve'}</td>
                <td>{h.sources.join(', ')}</td>
                <td><HostActions host={h.host}/></td>
              </tr>
            ))}
          </tbody>
        </table>
      ) : <p className="muted">No hosts{q ? ' match' : ' found'}.</p>}
      {hosts.length > SHOWN ? <p className="muted small">{hosts.length - SHOWN} more: filter, or open surface.json.</p> : null}
      {map.sources.length ? <>
        <h2>Sources</h2>
        <table>
          <thead><tr><th>Source</th><th>Hosts</th><th>Errors</th></tr></thead>
          <tbody>{map.sources.map(s => <tr key={s.name}><td>{s.name}</td><td>{s.results ?? '-'}</td><td>{s.errors ?? '-'}</td></tr>)}</tbody>
        </table>
      </> : null}
    </>
  );
}

function ProbeMap({ map }) {
  const [query, setQuery] = React.useState('');
  const q = query.trim().toLowerCase();
  const endpoints = map.endpoints.filter(e => !q || e.url.toLowerCase().includes(q));
  return (
    <>
      <p>Only <code>{map.host}</code> was touched. <HostActions host={map.host} url={map.target}/></p>
      {map.phases.length ? (
        <table>
          <thead><tr><th>Step</th><th>Tool</th><th>Status</th><th>Result</th></tr></thead>
          <tbody>{map.phases.map(p => <tr key={p.name}><td>{p.name}</td><td>{p.tool}</td><td>{p.status}</td><td>{[p.detail, ...p.errors].filter(Boolean).join('; ')}</td></tr>)}</tbody>
        </table>
      ) : null}
      <h2>Open ports</h2>
      <p>{map.ports.length ? map.ports.join(', ') : 'None found.'}</p>
      <h2>Web services</h2>
      {map.services.length ? (
        <table>
          <thead><tr><th>URL</th><th>Status</th><th>Title</th><th>Server</th><th>Technologies</th><th>TLS</th><th/></tr></thead>
          <tbody>
            {map.services.map(s => (
              <tr key={s.url}>
                <td><code>{s.url}</code></td><td>{s.status}</td><td>{s.title}</td><td>{s.server}</td><td>{s.tech.join(', ')}</td>
                <td>{s.tls ? [s.tls.tls_version, s.tls.subject_cn, s.tls.not_after && `until ${s.tls.not_after}`].filter(Boolean).map(String).join(' · ') : ''}</td>
                <td>{strixHref(s.url) ? <a className="btn btn-sm" href={strixHref(s.url)}>Scan with Strix</a> : null}</td>
              </tr>
            ))}
          </tbody>
        </table>
      ) : <p className="muted">None answered.</p>}
      <h2>Endpoints <small className="muted">{map.endpoints.length}</small></h2>
      {map.endpoints.length > 20 ? <Filter value={query} onChange={setQuery} label="Filter endpoints"/> : null}
      {endpoints.length ? (
        <table>
          <thead><tr><th>Method</th><th>URL</th><th>Status</th><th>Type</th></tr></thead>
          <tbody>{endpoints.slice(0, SHOWN).map(e => <tr key={`${e.method} ${e.url}`}><td>{e.method}</td><td><code>{e.url}</code></td><td>{e.status}</td><td>{e.type}</td></tr>)}</tbody>
        </table>
      ) : <p className="muted">{q ? 'No endpoints match.' : 'None found.'}</p>}
      {endpoints.length > SHOWN ? <p className="muted small">{endpoints.length - SHOWN} more: filter, or open surface.json.</p> : null}
      {map.forms.length ? <>
        <h2>Forms</h2>
        <table>
          <thead><tr><th>Page</th><th>Method</th><th>Action</th><th>Fields</th></tr></thead>
          <tbody>{map.forms.slice(0, SHOWN).map((f, i) => <tr key={i}><td><code>{f.page}</code></td><td>{f.method}</td><td><code>{f.action}</code></td><td>{f.parameters.join(', ')}</td></tr>)}</tbody>
        </table>
      </> : null}
      {map.parameters.length ? <><h2>Parameters seen</h2><p>{map.parameters.join(', ')}</p></> : null}
    </>
  );
}

function SurfaceMapView({ id, runs, onError }) {
  const run = runs?.find(r => r.id === id);
  const [map, setMap] = React.useState(null);
  const [missing, setMissing] = React.useState(false);
  const active = ACTIVE.has(run?.status);
  React.useEffect(() => {
    let live = true;
    const load = () => api(fileUrl(id, 'surface.json'))
      .then(text => { if (live) { setMap(readMap(typeof text === 'string' ? JSON.parse(text) : text)); setMissing(false); } })
      .catch(() => { if (live) setMissing(true); });
    load();
    const timer = active ? setInterval(() => { if (!document.hidden) load(); }, 5000) : null;
    return () => { live = false; if (timer) clearInterval(timer); };
  }, [id, active, onError]);
  return (
    <div className="glitch-run-page">
      <a className="glitch-back" href={`#/cyber/tools/surface?run=${encodeURIComponent(id)}`}><Icon name="back"/>Surface map runs</a>
      <div className="glitch-card">
        {missing && !map ? <EmptyState glyph="⌁" title={active ? 'No map yet' : 'No map'}>{active ? 'The map appears here as the run writes it.' : 'This run wrote no surface.json; see its output.'}</EmptyState>
          : !map ? <EmptyState glyph="⌁" title="Loading…"/>
          : (
            <div className="glitch-md">
              <h1>{map.mode === 'probe' ? map.host || map.target : map.target} {run ? <Status status={run.status}/> : null}</h1>
              {map.mode === 'probe' ? <ProbeMap map={map}/> : <PassiveMap map={map}/>}
              {map.notCovered.length ? <><h2>Not covered</h2><ul>{map.notCovered.map((n, i) => <li key={i}>{n}</li>)}</ul></> : null}
              <p className="muted small"><a href={runUrl(id)}>Findings, report and output</a></p>
            </div>
          )}
      </div>
    </div>
  );
}

export function SurfaceTool({ harness, runs, busy, refresh, params, actions, onError }) {
  const target = params?.get('target') || '';
  const mode = params?.get('mode') || '';
  const map = params?.get('map') || '';
  return (
    <>
      <PageHeader eyebrow="Attack surface"
        title={<span className="glitch-tool-title"><SurfaceMark size={30}/>{harness.label}</span>}
        description="Lists a domain's hosts from public sources, or maps one authorized host's ports, web services and pages. Deterministic, no model.">
        <HandRunNote label={harness.label}/>
      </PageHeader>
      {map ? <SurfaceMapView id={map} runs={runs} onError={onError}/> : (
        <RunWorkspace harness={harness} runs={runs} busy={busy} refresh={refresh} params={params} compose={target} noun="Map"
          onError={onError} actions={actions} empty="Map what a domain exposes"
          form={props => <SurfaceForm harness={harness} runs={runs} target={target} mode={mode} onError={onError} {...props}/>}/>
      )}
    </>
  );
}
