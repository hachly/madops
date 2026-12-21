// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import type { Harness } from '../../tests/src/boot.ts';
import type { BindingFile, Bindings, Expect } from '../../tests/src/acceptance/types.ts';
import { fake } from '../_support/fakes.ts';
import { ACCOUNT_TOOLS, channelAccount, numberOf } from '../_support/messaging.ts';
import { CALL_TOOLS, P, UNDO, fund, rang, ringIn, withNumber } from '../_support/phone.ts';
import { ADMIN, BIRCH_ADMIN, done, forbidden, mentions, refused, rest, userId, withRole } from '../_support/steps.ts';
import { CONTACT_TOOLS, KIM, M, USER, newContacts, query, row, settles, stepTag, total, window, withoutReporting } from './helpers.ts';

const SALES = 'Acme sales number';

async function trackingPage(h: Harness) {
  const browser = await h.browser();
  const page = await browser.page({ as: ADMIN, subAccount: 'Acme' });
  await page.goto(browser.path('Acme', 'settings/call-tracking'));
  await page.getByTestId('settings-call-tracking').waitFor({ state: 'visible', timeout: 20_000 });
  const toast = (text: string) => page.getByTestId('toast').filter({ hasText: text }).first();
  return { page, toast, said: (text: string) => toast(text).waitFor({ state: 'visible', timeout: 20_000 }).then(() => true, () => false) };
}
const TOOLS = [...ACCOUNT_TOOLS, ...CALL_TOOLS, ...UNDO, ...CONTACT_TOOLS];

export const uses: BindingFile['uses'] = {
  'reporting.call-tracking.source.ac1': [...TOOLS, 'phone-numbers.update', 'attribution.get'],
  'reporting.call-tracking.source.ac2': [...TOOLS, 'metrics.query'],
  'reporting.call-tracking.source.ac3': ACCOUNT_TOOLS,
  'reporting.call-tracking.source.ac4': [...ACCOUNT_TOOLS, 'number-pools.create'],
  'reporting.call-tracking.source.ac5': [...TOOLS, 'metrics.query'],
  'reporting.call-tracking.source.ac6': [...TOOLS, 'attribution.get'],
  'reporting.call-tracking.source.ac7': [...TOOLS, 'metrics.query'],
  'reporting.call-tracking.source.ac8': ACCOUNT_TOOLS,
};

type Source = Awaited<ReturnType<typeof assign>>;

async function assign(h: Harness, expect: Expect, name: string) {
  const number = await channelAccount(h, expect, SALES);
  return done(expect, rest(h, ADMIN), M.SourceAssign, { numberId: number.id, source: name }, `assigning ${SALES} to '${name}'`);
}

async function withSource<T>(h: Harness, expect: Expect, name: string, fn: (source: Source) => Promise<T>): Promise<T> {
  const source = await assign(h, expect, name);
  try {
    return await fn(source);
  } finally {
    await done(expect, rest(h, ADMIN), M.SourceUpdate, { id: source.id, numberId: null }, `taking ${SALES} off '${name}'`);
  }
}

async function ring(h: Harness, expect: Expect, n: number, to: string) {
  const people = await newContacts(h, expect, n, stepTag('caller'), { phone: true });
  for (const c of people) {
    const rung = await fake(h, 'voice').ring({ from: c.phone ?? '', to });
    await fake(h, 'voice').hangup(rung.externalId);
  }
  return people;
}

async function bySource(h: Harness, expect: Expect, period: { from: string; to: string }, n: number) {
  let last: Awaited<ReturnType<typeof query>> | null = null;
  await settles(
    async () => {
      last = await query(expect, rest(h, USER), { metric: M.METRICS.calls, period, breakdowns: ['source'] }, 'calls by source');
      return total(last);
    },
    (count) => count >= n,
    'the calls to be counted',
  );
  if (!last) throw new Error('no report');
  return last as Awaited<ReturnType<typeof query>>;
}

export default {
  'reporting.call-tracking.source.ac1': async ({ h, expect }) => {
    const name = `flyer ${stepTag()}`;
    const number = await channelAccount(h, expect, SALES);
    const [bob] = await newContacts(h, expect, 1, stepTag('bob'), { phone: true });
    if (!bob) throw new Error('no caller');
    await withNumber(h, expect, number.id, { routing: { ring: { kind: 'user', userId: userId(h, USER) } } }, () =>
      withSource(h, expect, name, async () => {
        const { period, value } = await window(h, () => ringIn(h, expect, bob, SALES));
        expect.equal(rang(h, value.carrierId), [userId(h, USER)], "the call rings as the number's routing says");
        await fake(h, 'voice').hangup(value.carrierId);
        expect.equal(row(await bySource(h, expect, period, 1), 'source', name), 1, `the call shows the source '${name}'`);
        const seen = await done(expect, rest(h, USER), M.AttributionGet, { contactId: bob.id }, "Bob's sources");
        expect.equal(seen.latest?.source, name, "and so does Bob's latest source");
      }),
    );
  },
  'reporting.call-tracking.source.ac2': async ({ h, expect }) => {
    await channelAccount(h, expect, 'Acme main number');
    const name = `flyer ${stepTag()}`;
    await withSource(h, expect, name, async () => {
      const { period } = await window(h, async () => {
        await ring(h, expect, 6, numberOf(SALES));
        await ring(h, expect, 4, numberOf('Acme main number'));
      });
      const report = await bySource(h, expect, period, 10);
      expect.equal(row(report, 'source', name), 6, `'${name}' shows 6`);
    });
  },
  'reporting.call-tracking.source.ac3': async ({ h, expect }) => {
    const number = await channelAccount(h, expect, SALES);
    await withRole(h, KIM, withoutReporting([]), async () => {
      forbidden(expect, await rest(h, KIM).call(M.SourceAssign.name, { numberId: number.id, source: 'flyer' }), 'assigning a number without manage settings in Reporting');
    });
  },
  'reporting.call-tracking.source.ac4': async ({ h, expect }) => {
    await fund(h, expect);
    const pool = await done(expect, rest(h, ADMIN), P.PoolCreate, { name: `site pool ${stepTag()}`, size: 1, ring: { kind: 'user', userId: userId(h, USER) } }, "the site's number pool");
    const pooled = pool.numberIds[0];
    if (!pooled) throw new Error('the pool has no number');
    const message = refused(expect, await rest(h, ADMIN).call(M.SourceAssign.name, { numberId: pooled, source: 'flyer' }), 'invalid_input', "assigning a pool's number to 'flyer'", 'numberId');
    mentions(expect, message, ['pool'], 'saying the number is in a pool');
  },
  'reporting.call-tracking.source.ac5': async ({ h, expect }) => {
    const name = `flyer ${stepTag()}`;
    await withSource(h, expect, name, async (source) => {
      const { period } = await window(h, () => ring(h, expect, 6, numberOf(SALES)));
      expect.equal(row(await bySource(h, expect, period, 6), 'source', name), 6, 'the source has 6 calls');
      const renamed = `spring ${name}`;
      const { page, said } = await trackingPage(h);
      await page.locator(`[data-testid="tracking-row"][data-name="${source.name}"]`).getByTestId('tracking-menu').click({ timeout: 20_000 });
      await page.getByTestId('tracking-edit').click();
      await page.getByTestId('tracking-name').fill(renamed);
      await page.getByTestId('tracking-save').click();
      expect.ok(await said(`${renamed} saved`), `renaming it '${renamed}' on the web`);
      let after: [number, number] = [0, 0];
      await settles(
        async () => {
          const report = await bySource(h, expect, period, 6);
          after = [row(report, 'source', renamed), row(report, 'source', name)];
          return after[0];
        },
        (moved) => moved === 6,
        `the 6 calls to show under '${renamed}'`,
      );
      expect.equal(after, [6, 0], `the 6 calls show under '${renamed}'`);
    });
  },
  'reporting.call-tracking.source.ac6': async ({ h, expect }) => {
    const name = `flyer ${stepTag()}`;
    const [ada] = await newContacts(h, expect, 1, stepTag('ada'), { phone: true, source: 'ads' });
    if (!ada) throw new Error('no Contact');
    await withSource(h, expect, name, async () => {
      const rung = await fake(h, 'voice').ring({ from: ada.phone ?? '', to: numberOf(SALES) });
      await fake(h, 'voice').hangup(rung.externalId);
      const seen = await settles(
        async () => ((await done(expect, rest(h, USER), M.AttributionGet, { contactId: ada.id }, "Ada's sources")).latest?.source === name ? 1 : 0),
        (v) => v === 1,
        'the call to be attributed',
      );
      expect.equal(seen, 1, `her latest source is '${name}'`);
      const after = await done(expect, rest(h, USER), M.AttributionGet, { contactId: ada.id }, "Ada's sources");
      expect.equal(after.first?.source, 'ads', "and her first source stays 'ads'");
    });
  },
  'reporting.call-tracking.source.ac7': async ({ h, expect }) => {
    const name = `flyer ${stepTag()}`;
    await channelAccount(h, expect, SALES);
    const { page, toast, said } = await trackingPage(h);
    await page.getByTestId('tracking-new').click({ timeout: 20_000 });
    await page.getByTestId('tracking-name').fill(name);
    await page.getByTestId('tracking-number').click();
    await page.getByTestId(`tracking-number-${numberOf(SALES)}`).click();
    await page.getByTestId('tracking-save').click();
    expect.ok(await said(`${name} added`), `assigning ${SALES} to '${name}' on the web`);
    await toast(`${name} added`).getByRole('button', { name: 'Undo' }).click({ timeout: 20_000 });
    const listedRow = page.locator(`[data-testid="tracking-row"][data-name="${name}"]`);
    expect.ok(await listedRow.waitFor({ state: 'detached', timeout: 20_000 }).then(() => true, () => false), 'after the undo the number has no source again: the source is gone from the list');
    const { period } = await window(h, () => ring(h, expect, 1, numberOf(SALES)));
    const report = await bySource(h, expect, period, 1);
    expect.equal(row(report, 'source', name), 0, 'calls after the undo record no source');
  },
  'reporting.call-tracking.source.ac8': async ({ h, expect }) => {
    const number = await channelAccount(h, expect, SALES);
    const outcome = await rest(h, BIRCH_ADMIN, 'Birch').call(M.SourceAssign.name, { numberId: number.id, source: 'flyer' });
    expect.refused(outcome, 'not_found', "the Admin of Birch assigns Acme's number to a source by id");
  },
} satisfies Bindings;
