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
import type { Driver, Outcome } from '../src/drivers.ts';
import { CARD, OWNER, ok, payAccount, rest } from './attack-payments.ts';

let h: Harness;
const LONG = 8 * 60_000;
const DAY = 86_400_000;
const TAG = randomUUID().slice(0, 6);
const BIRCH = 'Birch Admin';
let visits = 0;
const said = (o: Outcome) => (o.ok ? 'ok' : `${o.error.code}: ${o.error.message}`);
const pause = (ms: number) => new Promise<void>((resolve) => setTimeout(resolve, ms));
const visitor = (subAccount: string): Driver => h.visitor({ address: `198.51.100.${(visits++ % 200) + 20}`, brand: 'Harbor Digital', subAccount }).driver;

interface Place {
  plainFormId: string;
  webinarId: string;
  sessions: { id: string; startsAt: string }[];
}
const places: Record<'Acme' | 'Birch', Place> = { Acme: { plainFormId: '', webinarId: '', sessions: [] }, Birch: { plainFormId: '', webinarId: '', sessions: [] } };
let paidFormId = '';

async function plainForm(d: Driver, name: string): Promise<string> {
  const id = ok<{ id: string }>(
    await d.call('sites.forms.create', { name, fields: [{ key: 'email', label: 'Email', type: 'email', mapTo: 'contact.email', required: true }, { key: 'note', label: 'Anything we should know', type: 'text' }] }),
    `the form ${name}`,
  ).id;
  ok(await d.call('sites.forms.update', { id, publish: true }), `publishing ${name}`);
  return id;
}

async function webinar(d: Driver, name: string): Promise<Pick<Place, 'webinarId' | 'sessions'>> {
  const hour = (days: number) => new Date(Math.ceil((h.clock.now() + days * DAY) / 3_600_000) * 3_600_000).toISOString();
  const made = ok<{ project: { id: string }; webinarId: string; sessions: { id: string; startsAt: string | null }[] }>(
    await d.call('sites.webinars.create', { name, sessions: [hour(2), hour(3)].map((startsAt) => ({ startsAt, recurrence: null, mode: 'live' })) }),
    `the webinar ${name}`,
  );
  ok(await d.call('sites.projects.publish', { id: made.project.id }), `publishing ${name}`);
  return { webinarId: made.webinarId, sessions: made.sessions.map((s, i) => ({ id: s.id, startsAt: s.startsAt ?? hour(i + 2) })) };
}

beforeAll(async () => {
  h = await boot({ template: await acceptanceTemplate(), engine: true });
  h.currentStep = 'attack-merge-preview-registrants';
  const account = await payAccount(h);
  paidFormId = ok<{ id: string }>(
    await rest(h, 'Sam').call('sites.forms.create', {
      name: `Drop-in class ${TAG}`,
      paymentAccountId: account.id,
      fields: [
        { key: 'email', label: 'Email', type: 'email', mapTo: 'contact.email', required: true },
        { key: 'gift', label: 'Drop-in class', type: 'payment', payment: { donation: { minimum: { amountMicros: 5_000_000, currency: 'USD' } } } },
      ],
    }),
    'a drop-in class form that takes a payment',
  ).id;
  ok(await rest(h, 'Sam').call('sites.forms.update', { id: paidFormId, publish: true }), 'publishing it');
  places.Acme = { plainFormId: await plainForm(rest(h, 'Sam'), `Class feedback ${TAG}`), ...(await webinar(rest(h, 'Sam'), `Breathwork evening ${TAG}`)) };
  places.Birch = { plainFormId: await plainForm(rest(h, BIRCH, 'Birch'), `Birch feedback ${TAG}`), ...(await webinar(rest(h, BIRCH, 'Birch'), `Birch breathwork ${TAG}`)) };
}, LONG);
afterAll(async () => {
  await h?.close();
});

async function submitted(subAccount: 'Acme' | 'Birch', email: string, note: string): Promise<string> {
  const out = ok<{ submissionId: string | null; status: string }>(await visitor(subAccount).call('sites.forms.submit', { formId: places[subAccount].plainFormId, answers: { email, note } }), `filling ${subAccount}'s form`);
  if (out.submissionId === null) throw new Error(`the form saved no submission (${out.status})`);
  return out.submissionId;
}

async function checkout(email: string, pay: boolean): Promise<string> {
  const d = visitor('Acme');
  const out = ok<{ checkoutId: string | null; status: string }>(await d.call('sites.forms.submit', { formId: paidFormId, answers: { email, gift: { amountMicros: 20_000_000, currency: 'USD' } } }), 'filling the drop-in form');
  if (out.checkoutId === null) throw new Error(`the form answered no checkout (${out.status})`);
  const row = (await h.pools.admin.query<{ id: string }>('SELECT id::text FROM sites_form_checkouts WHERE checkout_id = $1', [out.checkoutId])).rows[0];
  if (!row) throw new Error('the form kept no waiting row');
  if (pay) {
    const paid = await d.call('payments.checkouts.complete', { id: out.checkoutId, card: CARD });
    if (!paid.ok) throw new Error(`paying: ${said(paid)}`);
    for (let i = 0; i < 100; i++) {
      await h.engine?.settle();
      if ((await h.pools.admin.query('SELECT 1 FROM sites_submissions WHERE id = $1', [row.id])).rowCount) break;
      await pause(200);
    }
  }
  return row.id;
}

async function registered(subAccount: 'Acme' | 'Birch', session: { id: string; startsAt: string }, email: string): Promise<void> {
  const out = await visitor(subAccount).call('sites.webinars.register', { webinarId: places[subAccount].webinarId, sessionId: session.id, startsAt: session.startsAt, email, firstName: 'Ines' });
  if (!out.ok) throw new Error(`registering in ${subAccount}: ${said(out)}`);
}

async function rowsOf(subAccount: string, contactId: string): Promise<{ submissions: number; trashed: number; checkouts: number; paid: number; registrations: number }> {
  const sub = h.world.subAccount(subAccount).id;
  const { rows } = await h.pools.admin.query<Record<string, string>>(
    `SELECT (SELECT count(*) FROM sites_submissions WHERE sub_account_id = $1 AND contact_id = $2) AS submissions,
            (SELECT count(*) FROM sites_submissions WHERE sub_account_id = $1 AND contact_id = $2 AND deleted_at IS NOT NULL) AS trashed,
            (SELECT count(*) FROM sites_form_checkouts WHERE sub_account_id = $1 AND contact_id = $2) AS checkouts,
            (SELECT count(*) FROM sites_form_checkouts w WHERE w.sub_account_id = $1 AND w.contact_id = $2 AND EXISTS (SELECT 1 FROM sites_submissions s WHERE s.id = w.id)) AS paid,
            (SELECT count(*) FROM sites_webinar_registrants WHERE sub_account_id = $1 AND contact_id = $2) AS registrations`,
    [sub, contactId],
  );
  const r = rows[0] ?? {};
  return { submissions: Number(r['submissions']), trashed: Number(r['trashed']), checkouts: Number(r['checkouts']), paid: Number(r['paid']), registrations: Number(r['registrations']) };
}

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
  const dir = join(logs, newest, 'merge-preview-registrants');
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
    await page.getByTestId('list-search').fill(TAG);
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
    await moves.filter({ hasText: 'registrations' }).waitFor({ timeout: 30_000 }).catch(() => undefined);
    await page.waitForTimeout(300);
    await page.screenshot({ path: join(shotDir(), `merge-dialog-${theme}.png`) }).catch(() => undefined);
    return (await moves.innerText({ timeout: 5_000 }).catch(() => '')).replace(/\s+/g, ' ').trim();
  } finally {
    await page.close().catch(() => undefined);
  }
}

describe("a member's form submissions, form checkouts and webinar registrations in a merge's preview and the merge", () => {
  it('the preview counts 4 submissions (one in the trash, one a paid checkout\'s), 2 checkouts and 2 registrations, over REST and in the dialog light and dark, none of Birch\'s; the merge moves exactly those', async () => {
    const email = `ines.${TAG}@example.com`;
    const b = ok<{ id: string }>(await rest(h, OWNER, 'Acme').call('contacts.create', { firstName: 'Ines', lastName: `Okafor ${TAG}`, email }), 'adding Ines').id;
    const k = ok<{ id: string }>(await rest(h, OWNER, 'Acme').call('contacts.create', { firstName: 'Ines', lastName: `Okafor-Reyes ${TAG}`, email: `ines.reyes.${TAG}@example.com` }), "adding Ines's other record").id;
    const names = { keep: `Ines Okafor-Reyes ${TAG}`, merge: `Ines Okafor ${TAG}` };

    const plain = [await submitted('Acme', email, 'First class'), await submitted('Acme', email, 'Second class'), await submitted('Acme', email, 'Third class')];
    ok(await rest(h, OWNER, 'Acme').call('sites.submissions.delete', { id: plain[2] ?? '' }), 'putting the third submission in the trash');
    await checkout(email, true);
    await checkout(email, false);
    for (const session of places.Acme.sessions) await registered('Acme', session, email);
    await submitted('Birch', email, 'Birch class');
    await registered('Birch', places.Birch.sessions[0] ?? { id: '', startsAt: '' }, email);
    await h.engine?.settle();
    const birchContact = (await h.pools.admin.query<{ id: string }>('SELECT contact_id::text AS id FROM sites_webinar_registrants WHERE sub_account_id = $1 AND project_id = $2', [h.world.subAccount('Birch').id, places.Birch.webinarId])).rows[0]?.id ?? '';
    expect(birchContact, "guard: Birch's registration names Birch's own Contact").not.toBe('');

    const before = { b: await rowsOf('Acme', b), k: await rowsOf('Acme', k), birch: await rowsOf('Birch', birchContact) };
    expect(before, 'guard: what each Contact holds before the merge').toEqual({
      b: { submissions: 4, trashed: 1, checkouts: 2, paid: 1, registrations: 2 },
      k: { submissions: 0, trashed: 0, checkouts: 0, paid: 0, registrations: 0 },
      birch: { submissions: 1, trashed: 0, checkouts: 0, paid: 0, registrations: 1 },
    });

    const preview = ok<{ moves: Record<string, number> }>(await rest(h, OWNER, 'Acme').call('contacts.merge.preview', { keepId: k, mergeId: b }), 'previewing the merge');
    expect({ submissions: preview.moves['submissions'], checkouts: preview.moves['checkouts'], registrations: preview.moves['registrations'] }, `the preview over REST (${JSON.stringify(preview.moves)})`).toEqual({
      submissions: 4,
      checkouts: 2,
      registrations: 2,
    });

    for (const theme of ['light', 'dark'] as const) {
      const shown = await dialogMoves(theme, names);
      console.log(`MERGE-PREVIEW-REGISTRANTS dialog ${theme}: ${shown}`);
      expect(shown, `the dialog's moves, ${theme}`).toContain('Form submissions 4');
      expect(shown, `the dialog's moves, ${theme}`).toContain('Form checkouts 2');
      expect(shown, `the dialog's moves, ${theme}`).toContain('Webinar registrations 2');
      expect(shown, `no move is named by its key, ${theme}`).not.toContain('crm.merge.move');
    }

    ok(await rest(h, OWNER, 'Acme').call('contacts.merge.apply', { keepId: k, mergeId: b }), 'merging Ines into her other record');
    await h.engine?.settle();
    const after = { b: await rowsOf('Acme', b), k: await rowsOf('Acme', k), birch: await rowsOf('Birch', birchContact) };
    expect(after, 'what the merge moved: exactly what the preview counted, Birch untouched').toEqual({
      b: { submissions: 0, trashed: 0, checkouts: 0, paid: 0, registrations: 0 },
      k: { submissions: 4, trashed: 1, checkouts: 2, paid: 1, registrations: 2 },
      birch: { submissions: 1, trashed: 0, checkouts: 0, paid: 0, registrations: 1 },
    });
  }, LONG);
});
