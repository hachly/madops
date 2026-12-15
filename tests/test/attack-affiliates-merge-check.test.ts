// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { randomUUID } from 'node:crypto';
import { mkdirSync, readdirSync, statSync } from 'node:fs';
import { join } from 'node:path';
import { fileURLToPath } from 'node:url';
import { afterAll, beforeAll, describe, expect, it } from 'vitest';
import { acceptanceTemplate } from '../src/acceptance/index.ts';
import type { BrowserPage } from '../src/browser.ts';
import { boot, type Harness } from '../src/index.ts';
import { OWNER, ok, payAccount, rest, usd } from './attack-payments.ts';
import { drain } from './attack-records.ts';

let h: Harness;
const LONG = 10 * 60_000;
const DAY = 86_400_000;
const TAG = randomUUID().slice(0, 6);
const NOOR = `n${TAG}`;
const ADMIN = 'Acme Admin';
const pause = (ms: number) => new Promise<void>((resolve) => setTimeout(resolve, ms));
const admin = () => rest(h, ADMIN);

beforeAll(async () => {
  h = await boot({ template: await acceptanceTemplate(), engine: true });
  h.currentStep = 'attack-affiliates-merge-check';
}, LONG);
afterAll(async () => {
  await h?.close();
});

let met = 0;
async function person(firstName: string, lastName = `Patient ${TAG}`): Promise<string> {
  const email = `${firstName}.${TAG}.${++met}@baysidedental.example`.toLowerCase();
  return ok<{ id: string }>(await rest(h, OWNER).call('contacts.create', { firstName, lastName, email }), `adding ${firstName} ${lastName}`).id;
}

let programs = 0;
async function programme(): Promise<string> {
  return ok<{ id: string }>(
    await admin().call('affiliate-programs.create', { name: `Bayside Dental partners ${TAG}-${++programs}`, commission: { type: 'percent', percent: 10, per: 'sale' }, levels: [{ percent: 5 }], waitingDays: 0, referralWindowDays: 90 }),
    'adding a programme',
  ).id;
}
async function enrol(programId: string, contactId: string, parent?: string): Promise<string> {
  return ok<{ id: string }>(await admin().call('affiliates.create', { programId, contactId, ...(parent === undefined ? {} : { parentAffiliateId: parent }) }), 'adding a partner').id;
}
const refer = async (affiliateId: string, contactId: string) => ok(await admin().call('affiliates.referrals.record', { affiliateId, contactId }), 'recording a referral');
const sale = async (affiliateId: string, contactId: string) => ok<{ id: string }>(await admin().call('affiliates.sales.add', { affiliateId, amount: usd(400), contactId }), 'adding a sale').id;

async function trash(id: string): Promise<void> {
  ok(await admin().call('records.bulk.start', { kind: 'affiliate', selection: { ids: [id] }, action: { type: 'delete' } }), 'deleting the partner');
  const until = Date.now() + 60_000;
  for (;;) {
    const { rows } = await h.pools.admin.query<{ trashed: boolean }>('SELECT deleted_at IS NOT NULL AS trashed FROM records WHERE id = $1', [id]);
    if (rows[0]?.trashed) return;
    if (Date.now() > until) throw new Error(`the partner ${id} is not in the trash after a minute`);
    await drain(h);
    await h.engine?.settle();
    await pause(100);
  }
}

async function merge(keep: string, merged: string): Promise<void> {
  const previewId = ok<{ id: string }>(await rest(h, OWNER).call('contacts.merge.preview', { keepId: keep, mergeId: merged }), 'previewing the merge').id;
  ok(await rest(h, OWNER).call('contacts.merge.apply', { previewId }), 'applying the merge');
  await h.engine?.settle();
}

interface Rows {
  affiliates: Record<string, string>;
  referrals: Record<string, string>;
  commissions: Record<string, string>;
}
async function rowsNow(): Promise<Rows> {
  const sub = h.world.subAccount('Acme').id;
  const read = async (sql: string) => Object.fromEntries((await h.pools.admin.query<{ id: string; v: string }>(sql, [sub])).rows.map((r) => [r.id, r.v]));
  return {
    affiliates: await read("SELECT id::text, contact_id::text AS v FROM affiliates WHERE sub_account_id = $1"),
    referrals: await read("SELECT id::text, concat_ws('/', affiliate_id, contact_id, self_referral) AS v FROM affiliate_referrals WHERE sub_account_id = $1"),
    commissions: await read("SELECT id::text, concat_ws('/', affiliate_id, customer_contact_id) AS v FROM affiliate_commissions WHERE sub_account_id = $1"),
  };
}
const changedBetween = (a: Record<string, string>, b: Record<string, string>) => Object.keys(a).filter((id) => b[id] !== a[id]);

function shotDir(): string {
  const logs = fileURLToPath(new URL('../../.check/logs/', import.meta.url));
  let newest = '';
  let at = 0;
  try {
    for (const name of readdirSync(logs)) {
      const s = statSync(join(logs, name));
      if (s.isDirectory() && s.mtimeMs > at) {
        at = s.mtimeMs;
        newest = name;
      }
    }
  } catch {
  }
  const dir = join(logs, newest, 'affiliates-merge-check');
  mkdirSync(dir, { recursive: true });
  return dir;
}

async function dialogMoves(theme: 'light' | 'dark', names: { keep: string; merge: string }): Promise<string> {
  const browser = await h.browser();
  const page: BrowserPage = await browser.page({ as: OWNER, subAccount: 'Acme' });
  await page.setViewportSize({ width: 1440, height: 900 });
  await page.addInitScript({ content: `localStorage.setItem('madops.preferences', JSON.stringify({ theme: ${JSON.stringify(theme)} }))` });
  try {
    await page.goto(browser.path('Acme', 'contacts'));
    await page.waitForFunction((t) => (globalThis as unknown as { document: { documentElement: { classList: { contains(c: string): boolean } } } }).document.documentElement.classList.contains(t), theme, { timeout: 30_000 });
    await page.getByTestId('list-search').fill(NOOR);
    const rows = page.getByRole('checkbox', { name: /^Select (?!this page|all )/ });
    for (let i = 0; i < 150 && (await rows.count()) !== 2; i++) await page.waitForTimeout(200);
    await page.waitForTimeout(500);
    for (const name of [names.keep, names.merge]) await page.getByRole('checkbox', { name: `Select ${name}`, exact: true }).check({ timeout: 30_000 });
    await page.getByTestId('bulk-merge').click();
    const dialog = page.getByTestId('merge-dialog');
    await dialog.waitFor({ state: 'visible', timeout: 30_000 });
    const keeps = dialog.getByTestId('merge-keep');
    await keeps.filter({ hasText: /\S/ }).waitFor({ timeout: 30_000 });
    if ((await keeps.innerText()).trim() !== names.keep) await dialog.getByRole('button', { name: 'Swap' }).click();
    await dialog.getByTestId('merge-keep').filter({ hasText: names.keep }).waitFor({ timeout: 30_000 });
    const moves = dialog.getByTestId('merge-moves');
    await moves.filter({ hasText: 'Affiliate' }).waitFor({ timeout: 30_000 }).catch(() => undefined);
    await page.waitForTimeout(300);
    await page.screenshot({ path: join(shotDir(), `merge-dialog-${theme}.png`) }).catch(() => undefined);
    return (await moves.innerText({ timeout: 5_000 }).catch(() => '')).replace(/\s+/g, ' ').trim();
  } finally {
    await page.close().catch(() => undefined);
  }
}

describe("a referral partner's enrolments, referrals and commissions in a merge's preview and the merge", () => {
  it('the preview counts 3 enrolments (not the purged one), 5 referrals and 5 commissions (not the one in a waiting payout), over REST and in the dialog light and dark; the merge moves exactly those', async () => {
    const names = { keep: `Noor Haddad ${NOOR}`, merge: `Noor Haddad-Reyes ${NOOR}` };
    const keep = await person('Noor', `Haddad ${NOOR}`);
    const merged = await person('Noor', `Haddad-Reyes ${NOOR}`);
    const yusuf = await person('Yusuf', `Haddad-Reyes ${TAG}`);

    const p3 = await programme();
    await enrol(p3, keep);
    const b3 = await enrol(p3, merged);
    await refer(b3, await person('Ines'));
    await trash(b3);
    await h.clock.advance(31 * DAY);
    let purged = false;
    for (const until = Date.now() + 120_000; !purged && Date.now() < until; ) {
      for (let i = 0; i < 3; i++) await h.clock.advance(60_000);
      await h.engine?.settle();
      purged = (await h.pools.admin.query('SELECT 1 FROM records WHERE id = $1', [b3])).rowCount === 0;
      if (!purged) await pause(500);
    }
    expect(purged, 'guard: B3 was purged from the trash').toBe(true);

    await payAccount(h);
    const p1 = await programme();
    const k1 = await enrol(p1, keep);
    const b1 = await enrol(p1, yusuf);
    const rami = await person('Rami');
    const r1 = await enrol(p1, rami, b1);
    const [x1, x2] = [await person('Viktor'), await person('Rosa')];
    await refer(b1, x1);
    await refer(b1, x2);
    await refer(b1, merged);
    const waiting = await sale(b1, x2);
    (h.fakes as unknown as { payments: { payoutBehaveNext(b: 'timeout-after-accept'): void } }).payments.payoutBehaveNext('timeout-after-accept');
    await admin().call('affiliate-payouts.create', { affiliateIds: [b1] });
    await h.engine?.settle();
    const payout = (await h.pools.admin.query<{ status: string }>('SELECT p.status FROM affiliate_commissions c JOIN affiliate_payouts p ON p.id = c.payout_id WHERE c.id = $1', [waiting])).rows[0];
    expect(payout?.status, "guard: the sale to Rosa sits in B1's payout, waiting on the provider").toBe('pending');
    await sale(b1, x1);
    await sale(b1, merged);
    await refer(r1, merged);
    await sale(r1, merged);
    await refer(k1, merged);
    await sale(k1, merged);
    await merge(merged, yusuf);
    const owner = (await h.pools.admin.query<{ contact_id: string }>('SELECT contact_id::text FROM affiliates WHERE id = $1', [b1])).rows[0]?.contact_id;
    expect(owner, "guard: B1 is Noor's second record's now").toBe(merged);

    const p2 = await programme();
    const b2 = await enrol(p2, merged);
    const x3 = await person('Callum');
    await refer(b2, x3);
    await sale(b2, x3);
    const p4 = await programme();
    await enrol(p4, keep);
    const b4 = await enrol(p4, merged);
    const x4 = await person('Saoirse');
    await refer(b4, x4);
    await sale(b4, x4);
    await trash(b4);
    await h.engine?.settle();

    const before = await rowsNow();
    console.log(`AFFILIATES-MERGE-CHECK before ${JSON.stringify({ b1, b2, b3, b4, k1, r1, keep, merged, rows: before })}`);
    const preview = ok<{ moves: Record<string, number> }>(await rest(h, OWNER).call('contacts.merge.preview', { keepId: keep, mergeId: merged }), 'previewing the merge');
    console.log(`AFFILIATES-MERGE-CHECK preview ${JSON.stringify(preview.moves)}`);
    expect({ affiliates: preview.moves['affiliates'], referrals: preview.moves['referrals'], commissions: preview.moves['commissions'] }, `the preview over REST (${JSON.stringify(preview.moves)})`).toEqual({
      affiliates: 3,
      referrals: 5,
      commissions: 5,
    });

    for (const theme of ['light', 'dark'] as const) {
      const shown = await dialogMoves(theme, names);
      console.log(`AFFILIATES-MERGE-CHECK dialog ${theme}: ${shown}`);
      expect(shown, `the dialog's moves, ${theme}`).toContain('Affiliate enrolments 3');
      expect(shown, `the dialog's moves, ${theme}`).toContain('Affiliate referrals 5');
      expect(shown, `the dialog's moves, ${theme}`).toContain('Affiliate commissions 5');
      expect(shown, `no move is named by its key, ${theme}`).not.toContain('crm.merge.move');
    }

    await merge(keep, merged);
    const after = await rowsNow();
    console.log(`AFFILIATES-MERGE-CHECK after ${JSON.stringify(after)}`);
    const moved = { affiliates: changedBetween(before.affiliates, after.affiliates), referrals: changedBetween(before.referrals, after.referrals), commissions: changedBetween(before.commissions, after.commissions) };
    expect({ affiliates: moved.affiliates.sort(), b3: after.affiliates[b3] ?? null }, "the enrolments whose Contact the merge changed: B1, B2 and B4; the purged B3's row, if kept, still names the merged record").toEqual({
      affiliates: [b1, b2, b4].sort(),
      b3: before.affiliates[b3] ?? null,
    });
    expect({ referrals: moved.referrals.length, commissions: moved.commissions.length }, 'the merge changed exactly as many referrals and commissions as the preview counted').toEqual({ referrals: 5, commissions: 5 });
    expect(after.commissions[waiting], 'the commission in the waiting payout stays under B1').toBe(before.commissions[waiting]);
  }, LONG);
});
