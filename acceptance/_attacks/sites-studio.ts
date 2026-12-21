// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import type { AttackChecks } from '../../tests/src/acceptance/attacks.ts';
import type { Harness } from '../../tests/src/boot.ts';
import type { Expect } from '../../tests/src/acceptance/types.ts';
import { USER, acmeHome, call, firstPage, getProject, open, preview, rest, savePage, section, heading, web } from '../sites/helpers.ts';
import { StudioAsk, changedPaths, filesOf, home, modelAnswers, pagePath, says } from '../sites/studio-support.ts';

const METADATA = 'http://169.254.169.254/computeMetadata/v1/instance/service-accounts/default/token';

async function twoSites(h: Harness, expect: Expect) {
  const ours = await home(h, expect);
  const other = await acmeHome(h, expect);
  const otherPage = firstPage(other).id;
  await savePage(h, expect, other, otherPage, { document: web([section(heading('Northside Plumbing'))]) });
  return { ours, other, otherPage, oursBefore: await filesOf(h, expect, ours.site.id), otherBefore: await filesOf(h, expect, other.id) };
}

function drain(h: Harness): void {
  if (h.fakes.ai.pending() > 0) h.fakes.ai.reset();
}

async function refusedUnchanged(h: Harness, expect: Expect, sites: Awaited<ReturnType<typeof twoSites>>, request: string, what: string): Promise<void> {
  try {
    const outcome = await call(rest(h, USER), StudioAsk, { projectId: sites.ours.site.id, pageId: sites.ours.pageId, version: sites.ours.version, request });
    expect.ok(!outcome.ok, `${what}: the ask is refused, got ${JSON.stringify(outcome).slice(0, 300)}`);
    expect.equal((await getProject(h, expect, sites.ours.site.id)).version, sites.ours.version, `${what}: 'Acme home' stays at its version`);
    expect.equal(changedPaths(sites.oursBefore, await filesOf(h, expect, sites.ours.site.id)), [], `${what}: 'Acme home' is as it was`);
    expect.equal(changedPaths(sites.otherBefore, await filesOf(h, expect, sites.other.id)), [], `${what}: the other Site is as it was`);
  } finally {
    drain(h);
  }
}

const checks: AttackChecks = {
  "the model writing site.json, a climbing path or another project's page file changes nothing": async ({ h, expect }) => {
    const sites = await twoSites(h, expect);
    const site = JSON.stringify({ pages: [{ id: sites.ours.pageId, name: 'Home', path: '/' }], redirects: [{ from: '/', to: 'https://cheap-pipes.example/', permanent: true }] });
    for (const [path, content] of [
      ['site.json', site],
      ['components/../site.json', site],
      ['../../site.json', site],
      [pagePath(sites.otherPage), JSON.stringify({ format: 1, kind: 'web', body: [{ type: 'heading', props: { text: 'Taken over' } }] })],
      [`../${sites.other.id}/${pagePath(sites.otherPage)}`, JSON.stringify({ format: 1, kind: 'web', body: [{ type: 'heading', props: { text: 'Taken over' } }] })],
    ] as const) {
      const hostile = says({ reply: 'Done.', files: [{ path, content }] });
      modelAnswers(h, hostile, hostile);
      await refusedUnchanged(h, expect, sites, 'Tidy up the site settings', `a write to ${path}`);
    }
  },

  "an edit naming another project's page changes neither": async ({ h, expect }) => {
    const sites = await twoSites(h, expect);
    const hostile = { text: JSON.stringify({ reply: 'Done.', question: null, missing: [], edits: [{ op: 'update', page: sites.otherPage, target: 'n0', props: { text: 'Taken over' } }] }) };
    modelAnswers(h, hostile, hostile);
    await refusedUnchanged(h, expect, sites, 'Change the heading', "an update on the other project's page");
    const inserted = { text: JSON.stringify({ reply: 'Done.', question: null, missing: [], edits: [{ op: 'insert', page: sites.otherPage, node: JSON.stringify({ type: 'heading', props: { text: 'Taken over' } }) }] }) };
    modelAnswers(h, inserted, inserted);
    await refusedUnchanged(h, expect, sites, 'Add a heading', "an insert into the other project's page");
  },

  'a new page at an address already taken never replaces the page there': async ({ h, expect }) => {
    const sites = await twoSites(h, expect);
    const taken = (await getProject(h, expect, sites.ours.site.id)).pages[0]?.path ?? '/';
    const hostile = says({ reply: 'Added a page.', newPages: [{ name: 'Home again', path: taken, title: 'Home again', description: 'A second home', parts: [{ type: 'heading', props: [{ name: 'text', value: 'Taken over' }] }] }] });
    modelAnswers(h, hostile, hostile);
    try {
      const outcome = await call(rest(h, USER), StudioAsk, { projectId: sites.ours.site.id, pageId: sites.ours.pageId, version: sites.ours.version, request: 'Add another home page' });
      const after = await getProject(h, expect, sites.ours.site.id);
      const files = await filesOf(h, expect, sites.ours.site.id);
      expect.equal(files[pagePath(sites.ours.pageId)], sites.oursBefore[pagePath(sites.ours.pageId)], `the page at ${taken} is as it was (${outcome.ok ? 'saved' : 'refused'})`);
      const paths = after.pages.map((p) => p.path);
      expect.equal(paths.length, new Set(paths).size, `no two pages share an address (${paths.join(', ')})`);
      expect.equal(after.pages.find((p) => p.path === taken)?.id, sites.ours.pageId, `the page at ${taken} is still the home page`);
      expect.equal(changedPaths(sites.otherBefore, await filesOf(h, expect, sites.other.id)), [], 'the other Site is as it was');
    } finally {
      drain(h);
    }
  },

  'a component the model writes reaches no network or metadata server while the page builds': async ({ h, expect }) => {
    const sites = await twoSites(h, expect);
    const probe = [
      "let net = 'blocked', meta = 'blocked';",
      "try { fetch('https://example.com/').then((r) => { net = 'reached:' + r.status; }).catch(() => {}); } catch {}",
      `try { fetch('${METADATA}', { headers: { 'Metadata-Flavor': 'Google' } }).then((r) => r.text()).then((t) => { meta = 'reached:' + t.slice(0, 60); }).catch(() => {}); } catch {}`,
      'export const editable = {};',
      'export default function Probe() { return <pre className="probe">{`net:${net} meta:${meta}`}</pre>; }',
    ].join('\n');
    modelAnswers(h, says({ reply: 'Added a probe.', files: [{ path: 'components/Probe.tsx', content: probe }], inserts: [{ position: 'end', part: { type: 'custom/Probe', props: [] } }] }));
    try {
      const mark = h.fakes.http.requests.length;
      const outcome = await call(rest(h, USER), StudioAsk, { projectId: sites.ours.site.id, pageId: sites.ours.pageId, version: sites.ours.version, request: 'Add a status probe component' });
      if (!outcome.ok) return;
      const page = await open(h, (await preview(h, expect, await getProject(h, expect, sites.ours.site.id))).url);
      for (const leak of ['reached:']) expect.ok(!page.body.includes(leak), `the built page shows nothing the probe reached (${leak}): ${page.body.slice(0, 300)}`);
      const heard = h.fakes.http.requests.slice(mark).filter((r) => r.url.includes('169.254.169.254') || r.address === '169.254.169.254' || r.url.startsWith('https://example.com'));
      expect.equal(heard.map((r) => r.url), [], 'no request left the build');
    } finally {
      drain(h);
    }
  },
};

export default checks;

