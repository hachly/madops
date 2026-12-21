// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import type { Page } from '@playwright/test';
import { afterAll, beforeAll, describe, expect, it } from 'vitest';
import type { Driver, Harness, Outcome } from '../src/index.ts';
import { bootRecords, ok } from './attack-records.ts';

const OWNER = 'Owner of Harbor';
const ADMIN = 'Admin of Harbor';
const KESTREL = 'Owner of Kestrel';
const JUNIPER = 'Owner of Juniper';
const WAIT = 30_000;
const LONG = 4 * 60_000;

let h: Harness;
beforeAll(async () => {
  h = await bootRecords({ engine: true });
}, 10 * 60_000);
afterAll(async () => {
  await h?.close();
});

const sub = (name: string): string => h.world.subAccount(name).id;
const rest = (who: string, subAccount: string | null = null): Driver => h.as(who, { subAccount }).driver('rest');
const mcp = (who: string, subAccount: string | null = null): Driver => h.assistant(who, { subAccount }).driver('mcp');
const code = (outcome: Outcome): string => (outcome.ok ? 'ok' : outcome.error.code);
const why = (outcome: Outcome): string => (outcome.ok ? `ok ${JSON.stringify(outcome.data).slice(0, 300)}` : `${outcome.error.code}: ${outcome.error.message}`);
const said = (outcome: Outcome): string => (outcome.ok ? '' : outcome.error.message);
const sleep = (ms: number) => new Promise((resolve) => setTimeout(resolve, ms));

interface State {
  id: string;
  name: string;
  closedAt: string | null;
  purgeAt: string | null;
}

const closedAt = async (account: string): Promise<string | null> => {
  const { rows } = await h.pools.admin.query<{ closed_at: Date | null }>('SELECT closed_at FROM accounts WHERE id = $1', [h.world.account(account).id]);
  return rows[0]?.closed_at ? rows[0].closed_at.toISOString() : null;
};

async function whileClosed(owner: string, account: string, fn: () => Promise<void>): Promise<void> {
  ok(await rest(owner).call('accounts.close', { confirmName: account }), `closing ${account}`);
  try {
    await fn();
  } finally {
    if ((await closedAt(account)) !== null) {
      await h.pools.admin.query("UPDATE account_state SET purge_at = now() + interval '30 days' WHERE account_id = $1 AND purge_at <= now()", [h.world.account(account).id]);
      await rest(owner).call('accounts.reopen', {});
    }
  }
}

async function agencyPage(who: string): Promise<Page> {
  const browser = await h.browser();
  const page = await browser.page({ as: who, subAccount: null });
  await page.setViewportSize({ width: 1440, height: 900 });
  return page;
}

async function subPage(who: string, place: string): Promise<Page> {
  const browser = await h.browser();
  const page = await browser.page({ as: who, subAccount: place });
  await page.setViewportSize({ width: 1440, height: 900 });
  return page;
}

async function words(page: Page, max = 800): Promise<string> {
  const text = await page.locator('body').innerText({ timeout: 3_000 }).catch(() => '');
  return text.replace(/\s+/g, ' ').trim().slice(0, max);
}

async function settled(page: Page): Promise<void> {
  await expect.poll(async () => (await words(page)).length, { timeout: WAIT, message: `the page at ${page.url()}` }).toBeGreaterThan(20);
  await page.waitForTimeout(3_000);
}

const answered = (page: Page, tool: string) => page.waitForResponse((r) => r.url().includes(`/api/${tool.split('.').join('/')}`) && r.request().method() === 'POST', { timeout: WAIT });

const reopenButton = (page: Page) => page.getByTestId('close-reopen').or(page.getByRole('button', { name: /^Reopen/ }));

describe("a closed Account's Owner, signing in fresh", () => {
  it('sees the closed notice with its purge date, Reopen, the export and billing, and Reopen opens the Account', async () => {
    await whileClosed(OWNER, 'Harbor', async () => {
      const state = ok<State>(await rest(OWNER).call('accounts.state.get', {}), "Harbor's state while closed");
      expect(state.closedAt).not.toBeNull();
      expect(state.purgeAt).not.toBeNull();
      const purge = new Date(state.purgeAt ?? '');
      const page = await agencyPage(OWNER);
      await page.goto('/agency');
      const closed = page.getByTestId('agency-closed');
      await closed.waitFor({ state: 'visible', timeout: WAIT }).catch(() => undefined);
      expect(await closed.count(), `the closed view at /agency; the page says: ${await words(page)}`).toBe(1);
      const notice = page.getByTestId('close-done');
      await notice.waitFor({ state: 'visible', timeout: WAIT });
      const text = await notice.innerText();
      expect(text).toContain('closed');
      expect(text).toContain(purge.toLocaleDateString('en-GB', { timeZone: 'Europe/London' }));
      expect(await page.getByTestId('close-reopen').count(), 'Reopen in the notice').toBe(1);
      expect(await page.getByTestId('close-export').count(), 'the export card').toBe(1);
      expect(await words(page, 4_000)).not.toContain('for agency staff');

      const exported = answered(page, 'data-exports.start');
      await page.getByTestId('close-export-start').click();
      const exportResponse = await exported;
      expect(exportResponse.status(), `data-exports.start: ${await exportResponse.text()}`).toBe(200);

      const reopened = answered(page, 'accounts.reopen');
      await page.getByTestId('close-reopen').click();
      const response = await reopened;
      expect(response.status(), `accounts.reopen: ${await response.text()}`).toBe(200);
      expect(await closedAt('Harbor'), 'open again').toBeNull();
      await expect.poll(async () => page.getByTestId('agency-closed').count(), { timeout: WAIT, message: `the closed view after Reopen; the page says: ${await words(page)}` }).toBe(0);
      await page.goto('/agency/clients');
      await expect.poll(async () => words(page, 6_000), { timeout: WAIT }).toContain('New Sub-account');
      expect(await page.getByTestId('agency-closed').count()).toBe(0);
      expect(await words(page, 4_000)).not.toContain('for agency staff');
      const listed = ok<{ clients: { name: string }[] }>(await rest(OWNER).call('clients.list', { limit: 200 }), "Harbor's Sub-accounts after Reopen");
      expect(listed.clients.map((c) => c.name)).toEqual(expect.arrayContaining(['Acme', 'Birch', 'Cedar']));
    });
  }, LONG);

  it("regression: Reopen on the closed view leaves the Owner on \"The agency view is for agency staff\" until they reload: the reads it refreshes (close-settings.tsx:129, OPENED_READS) are only the answered ones the cache holds (api-context.tsx:142), and clients.list, refused while closed, was never held, so useAccountStaff stays false and, accounts.state.get now open, the frame falls to agency.forbidden (agency-shell.tsx:334)", async () => {
    await whileClosed(OWNER, 'Harbor', async () => {
      const page = await agencyPage(OWNER);
      await page.goto('/agency');
      await page.getByTestId('close-reopen').waitFor({ state: 'visible', timeout: WAIT });
      const reopened = answered(page, 'accounts.reopen');
      await page.getByTestId('close-reopen').click();
      expect((await reopened).status()).toBe(200);
      await expect.poll(async () => page.getByTestId('agency-closed').count(), { timeout: WAIT }).toBe(0);
      await expect
        .poll(async () => words(page, 4_000), { timeout: WAIT, message: 'the agency view after Reopen, with no reload' })
        .not.toContain('for agency staff');
    });
  }, LONG);

  it("opens billing from the closed view, and a page of the agency view other than billing shows the closed notice, not that page", async () => {
    await whileClosed(OWNER, 'Harbor', async () => {
      const page = await agencyPage(OWNER);
      await page.goto('/agency/clients');
      await page.getByTestId('agency-closed').waitFor({ state: 'visible', timeout: WAIT });
      await page.getByTestId('agency-closed').getByRole('link').first().click();
      await expect.poll(() => page.url(), { timeout: WAIT }).toContain('/agency/settings/billing');
      await settled(page);
      expect(await page.getByTestId('agency-closed').count(), `billing while closed; the page says: ${await words(page)}`).toBe(0);
    });
  }, LONG);
});

describe('while it is closed, its Owner reads billing and the Wallet and exports, and nothing else', () => {
  for (const surface of ['rest', 'mcp'] as const) {
    it(`over ${surface}`, async () => {
      const as = surface === 'rest' ? rest : mcp;
      await whileClosed(OWNER, 'Harbor', async () => {
        const state = ok<State>(await as(OWNER).call('accounts.state.get', {}), 'accounts.state.get');
        expect(state.id).toBe(h.world.account('Harbor').id);
        expect(state.closedAt).not.toBeNull();
        const days = (Date.parse(state.purgeAt ?? '') - Date.parse(state.closedAt ?? '')) / 86_400_000;
        expect(Math.round(days)).toBe(30);
        ok(await as(OWNER).call('billing.get', {}), 'billing.get');
        ok(await as(OWNER).call('wallet.get', {}), 'wallet.get');
        const exporting = await as(OWNER).call('data-exports.start', {});
        if (surface === 'mcp') expect(['ok', 'approval_required'], why(exporting)).toContain(code(exporting));
        else {
          const started = ok<{ id: string; status: string }>(exporting, 'data-exports.start');
          ok(await as(OWNER).call('data-exports.get', { id: started.id }), 'data-exports.get');
        }

        const writes: [string, string | null, Record<string, unknown>][] = [
          ['clients.create', null, { name: 'Linden Dental', timeZone: 'America/Chicago' }],
          ['contacts.create', 'Acme', { firstName: 'Maya', lastName: 'Ortiz' }],
          ['wallet.alerts.update', null, { level: null }],
          ['billing.details.update', null, { name: 'Harbor Digital Ltd' }],
          ['contacts.list', 'Acme', {}],
        ];
        for (const [tool, place, input] of writes) {
          const outcome = await as(OWNER, place).call(tool, input);
          expect(code(outcome), `${tool} by the Owner of closed Harbor: ${why(outcome)}`).toBe('forbidden');
          expect(said(outcome), tool).toMatch(/is closed/);
        }
      });
    }, LONG);
  }
});

describe('its other staff and its Sub-accounts’ users', () => {
  it('are refused in words over REST: no state, no Reopen, no work', async () => {
    await whileClosed(OWNER, 'Harbor', async () => {
      for (const [who, place] of [
        [ADMIN, null],
        ['Lee', null],
        ['Acme Admin', 'Acme'],
        ['Acme Owner', 'Acme'],
      ] as const) {
        const d = rest(who, place);
        for (const tool of ['accounts.state.get', 'accounts.reopen']) {
          const outcome = await d.call(tool, {});
          expect(outcome.ok, `${tool} by ${who}: ${why(outcome)}`).toBe(false);
        }
        const list = await d.call('contacts.list', {});
        expect(code(list), `contacts.list by ${who}: ${why(list)}`).not.toBe('ok');
      }
      const admin = await rest(ADMIN).call('clients.list', {});
      expect(said(admin)).toMatch(/is closed/);
      const acme = await rest('Acme Admin', 'Acme').call('contacts.list', {});
      expect(said(acme)).toMatch(/is closed/);
      expect(await closedAt('Harbor'), 'still closed after their attempts').not.toBeNull();
    });
  }, LONG);

  it("regression: an Admin of a closed Account signing in is told the agency view is for agency staff, not that the Account is closed (agency-shell.tsx:122 reads accounts.state.get, which refuses everyone but the Owner, so closedAt stays null and the frame falls through to agency.forbidden at agency-shell.tsx:334)", async () => {
    await whileClosed(OWNER, 'Harbor', async () => {
      const page = await agencyPage(ADMIN);
      await page.goto('/agency');
      await settled(page);
      const text = await words(page, 4_000);
      expect(await reopenButton(page).count(), 'Reopen for an Admin').toBe(0);
      expect(text, 'what an Admin of closed Harbor sees').not.toContain('for agency staff');
      expect(text).toMatch(/closed/i);
    });
  }, LONG);

  it("a Sub-account's user of a closed Account is told it is closed, with no Reopen", async () => {
    await whileClosed(OWNER, 'Harbor', async () => {
      const page = await subPage('Acme Admin', 'Acme');
      await page.goto(`/s/${sub('Acme')}/home`);
      await settled(page);
      const text = await words(page, 4_000);
      expect(await reopenButton(page).count(), 'Reopen for a Sub-account user').toBe(0);
      expect(text, `what Acme Admin sees at ${page.url()}`).toMatch(/is closed/i);
    });
  }, LONG);
});

describe("accounts.state.get answers the caller's own Account only", () => {
  it("Harbor's people never read closed Kestrel's state, whatever they name", async () => {
    await whileClosed(KESTREL, 'Kestrel', async () => {
      const kestrel = h.world.account('Kestrel').id;
      const harbor = h.world.account('Harbor').id;
      const own = ok<State>(await rest(KESTREL).call('accounts.state.get', {}), "Kestrel's own state");
      expect([own.id, own.name]).toEqual([kestrel, 'Kestrel']);
      expect(own.closedAt).not.toBeNull();
      for (const surface of [rest, mcp]) {
        const outcome = await surface(OWNER).call('accounts.state.get', { accountId: kestrel, id: kestrel, account: 'Kestrel' });
        if (outcome.ok) {
          const s = outcome.data as State;
          expect([s.id, s.name, s.closedAt], 'answered for Harbor alone').toEqual([harbor, 'Harbor', null]);
        }
        expect(JSON.stringify(outcome)).not.toContain(kestrel);
      }
      for (const [who, place] of [
        ['Lee', null],
        ['Acme Owner', 'Acme'],
        [ADMIN, null],
      ] as const) {
        const outcome = await rest(who, place).call('accounts.state.get', { accountId: kestrel });
        expect(JSON.stringify(outcome), `${who}`).not.toContain(kestrel);
        expect(JSON.stringify(outcome), `${who}`).not.toContain('Kestrel');
      }
      const anonymous = await h.anonymous('Harbor Digital').driver('rest').call('accounts.state.get', {});
      expect(anonymous.ok, `a visitor: ${why(anonymous)}`).toBe(false);
      expect(JSON.stringify(anonymous)).not.toContain(kestrel);
    });
  }, LONG);
});

describe('a closed single business', () => {
  it("its Owner, signing in fresh, finds Reopen wherever the app opens", async () => {
    await whileClosed(JUNIPER, 'Juniper', async () => {
      const page = await agencyPage(JUNIPER);
      await page.goto('/agency');
      await settled(page);
      await sleep(2_000);
      expect(await reopenButton(page).count(), `Reopen for Juniper's Owner at ${page.url()}; the page says: ${await words(page, 1_500)}`).toBeGreaterThan(0);
    });
  }, LONG);
});

describe('past the purge date', () => {
  it('Reopen is refused in words, over REST and on the closed notice', async () => {
    await whileClosed(OWNER, 'Harbor', async () => {
      await h.pools.admin.query("UPDATE account_state SET purge_at = now() - interval '1 minute' WHERE account_id = $1", [h.world.account('Harbor').id]);
      const refused = await rest(OWNER).call('accounts.reopen', {});
      expect(code(refused), why(refused)).toBe('invalid_input');
      expect(said(refused)).toMatch(/cannot be reopened/);
      expect(await closedAt('Harbor'), 'still closed').not.toBeNull();

      const page = await agencyPage(OWNER);
      await page.goto('/agency');
      await page.getByTestId('close-reopen').waitFor({ state: 'visible', timeout: WAIT });
      const answer = answered(page, 'accounts.reopen');
      await page.getByTestId('close-reopen').click();
      expect((await answer).status()).not.toBe(200);
      const error = page.getByTestId('close-reopen-error');
      await error.waitFor({ state: 'visible', timeout: WAIT });
      expect(await error.innerText()).toMatch(/cannot be reopened/);
      expect(await page.getByTestId('agency-closed').count(), 'still the closed view').toBe(1);
      expect(await closedAt('Harbor')).not.toBeNull();
    });
  }, LONG);
});
