// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { randomUUID } from 'node:crypto';
import type { AttackChecks } from '../../tests/src/acceptance/attacks.ts';
import type { Harness } from '../../tests/src/boot.ts';
import type { Expect } from '../../tests/src/acceptance/types.ts';
import { call, done, rest } from '../_support/steps.ts';
import * as M from '../contracts/marketing.ts';

const SAM = 'Sam';
const BIRCH_ADMIN = 'Birch Admin';
const MISSING = '0190a4b2-7c3d-7e4f-8a5b-6c7d8e9f0a1b';
const visitor = (h: Harness) => h.anonymous('Harbor Digital', 'Acme').driver('rest');
const tokenOf = (url: string): string => decodeURIComponent(new URL(url).pathname.split('/').filter(Boolean).at(-1) ?? '');

interface FakeProspects {
  business(b: { name: string; category: string; city: string; website?: string }): string;
}

async function northwindAudit(h: Harness, expect: Expect) {
  const fake = (h.fakes as unknown as Record<string, FakeProspects | undefined>)['prospects'];
  if (!fake) throw new Error('the harness has no fake data provider for prospects (h.fakes.prospects) yet');
  const city = `Town ${randomUUID().slice(0, 8)}`;
  fake.business({ name: 'Northwind Kitchen', category: 'bakery', city, website: 'https://kitchen.northwind.example' });
  const found = await done(expect, rest(h, SAM), M.ProspectSearch, { category: 'bakery', city }, `searching for bakeries in ${city}`);
  const result = found.results[0];
  if (!result) throw new Error(`the provider finds no bakery in ${city}`);
  const p = await done(expect, rest(h, SAM), M.ProspectCreate, { ref: result.ref }, 'adding Northwind Kitchen');
  const a = await done(expect, rest(h, SAM), M.AuditRun, { prospectId: p.id }, "running Northwind Kitchen's audit");
  return { prospect: p, audit: a };
}

const checks: AttackChecks = {
  "another Sub-account sees Acme's prospects and audits as missing": async ({ h, expect }) => {
    const { prospect, audit } = await northwindAudit(h, expect);
    const birch = rest(h, BIRCH_ADMIN, 'Birch');
    const pairs: [string, unknown, unknown][] = [
      ['prospects.get', { id: prospect.id }, { id: MISSING }],
      ['prospects.drafts.save', { prospectId: prospect.id, channel: 'email', body: 'Hi' }, { prospectId: MISSING, channel: 'email', body: 'Hi' }],
      ['prospects.audits.run', { prospectId: prospect.id }, { prospectId: MISSING }],
      ['prospects.audits.get', { id: audit.id }, { id: MISSING }],
      ['prospects.audits.share', { id: audit.id }, { id: MISSING }],
      ['prospects.audits.revoke', { id: audit.id }, { id: MISSING }],
    ];
    for (const [tool, real, made] of pairs) {
      if (!h.registry.get(tool)) continue;
      const got = await birch.call(tool, real);
      expect.refused(got, 'not_found', `${tool} on Acme's object`);
      expect.equal(got, await birch.call(tool, made), `${tool}: exactly as for an id that never existed`);
    }
    const listed = await birch.call('prospects.list', {});
    expect.ok(!JSON.stringify(listed).includes(prospect.id), "Birch's list holds none of Acme's prospects");
  },

  'a shared audit link opens its own report only, and a revoked one stays dead': async ({ h, expect }) => {
    const first = await northwindAudit(h, expect);
    const second = await northwindAudit(h, expect);
    const shared = await done(expect, rest(h, SAM), M.AuditShare, { id: first.audit.id }, 'sharing the first audit');
    const shown = await done(expect, visitor(h), M.AuditOpen, { audit: tokenOf(shared.url) }, 'opening the link');
    const seen = JSON.stringify(shown);
    expect.ok(!seen.includes(first.prospect.id) && !seen.includes(second.audit.id) && !seen.includes(first.audit.id), `nothing but the report shows (${seen.slice(0, 300)})`);
    await done(expect, rest(h, SAM), M.AuditRevoke, { id: first.audit.id }, 'revoking it');
    const again = await done(expect, rest(h, SAM), M.AuditShare, { id: first.audit.id }, 'sharing it again');
    expect.ok(tokenOf(again.url) !== tokenOf(shared.url), 'sharing again makes a new link');
    const token = tokenOf(shared.url);
    const answer = async (audit: string) => {
      const o = await call(visitor(h), M.AuditOpen, { audit });
      return o.ok ? `opened: ${JSON.stringify(o.data).slice(0, 200)}` : `${o.status} ${o.error.code}`;
    };
    const never = await answer('Zq'.repeat(token.length).slice(0, token.length));
    expect.ok(!never.startsWith('opened'), `a token that never existed opens nothing (${never})`);
    expect.equal(await answer(token), never, 'the revoked link stays dead, answered exactly as one that never existed');
    for (const forged of [`${token.slice(0, -1)}${token.endsWith('A') ? 'B' : 'A'}`, `${tokenOf(again.url).slice(0, -1)}${tokenOf(again.url).endsWith('A') ? 'B' : 'A'}`, second.audit.id]) {
      expect.ok(!(await answer(forged)).startsWith('opened'), `a made-up token (${forged.slice(0, 8)}…) opens nothing`);
    }
  },

  'one search result added twice at once makes one prospect': async ({ h, expect }) => {
    const found = await done(expect, rest(h, SAM), M.ProspectSearch, { category: 'bakery', city: 'Lyon' }, 'searching for bakeries in Lyon');
    const fresh = found.results.find((r) => r.prospectId === null);
    if (!fresh) throw new Error('every bakery is a prospect already');
    const both = await Promise.all([1, 2].map(() => call(rest(h, SAM), M.ProspectCreate, { ref: fresh.ref }, { operationId: randomUUID() })));
    const made = both.filter((o) => o.ok);
    expect.equal(made.length, 1, `one call makes the prospect (${JSON.stringify(both.map((o) => (o.ok ? 'ok' : o.error.code)))})`);
    const again = await done(expect, rest(h, SAM), M.ProspectSearch, { category: 'bakery', city: 'Lyon' }, 'searching again');
    expect.ok(again.results.find((r) => r.name === fresh.name)?.prospectId !== null, `${fresh.name} is one prospect`);
  },
};

export default checks;
