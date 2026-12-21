// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { createHmac, randomUUID } from 'node:crypto';
import { isAppPage } from '@mados/tools';
import { afterAll, beforeAll, describe, expect, it } from 'vitest';
import { acceptanceTemplate } from '../src/acceptance/index.ts';
import { sesEvent } from '../src/fakes-aws.ts';
import { mcpDriver, type Driver, type Harness, type Outcome } from '../src/index.ts';
import { draftAgent, onChannel, writesIn } from './attack-ai.ts';
import { readyToText } from './attack-bulk-send.ts';
import { acmeMain, person, until } from './attack-prompt-injection.ts';
import { bootRecords, ok } from './attack-records.ts';

const OWNER = 'Owner of Harbor';
const HARBOR_ADMIN = 'Admin of Harbor';
const ACME_ADMIN = 'Acme Admin';
const ACME_USER = 'Acme User';
const HARBOR_DIGITAL = 'Harbor Digital';
const FAKE_SECRET = 'whsec_fake_provider_for_tests_only';
const WAIT = 30_000;

let h: Harness;
beforeAll(async () => {
  h = await bootRecords({ template: await acceptanceTemplate(), engine: true, ses: true, relay: {} });
  await readyToText(h);
}, 10 * 60_000);
afterAll(async () => {
  await h?.close();
});

interface Item {
  id: string;
  kind: string;
  title: string;
  detail: string;
  subAccountId: string | null;
  about: { kind: string; id: string } | null;
  fix: { label: string; tool: string | null; input: unknown; url: string | null };
  createdAt: string;
  deadline: string | null;
}

const sub = (name: string): string => h.world.subAccount(name).id;
const rest = (who: string, place: string | null): Driver => h.as(who, { subAccount: place }).driver('rest');
const mcp = (who: string, place: string | null): Driver => h.assistant(who, { subAccount: place }).driver('mcp');
const usd = (units: number) => ({ amountMicros: Math.round(units * 1_000_000), currency: 'USD' });
const tag = (): string => randomUUID().slice(0, 8);
const why = (outcome: Outcome): string => (outcome.ok ? 'ok' : `${outcome.error.code}: ${outcome.error.message}`);

async function itemsOf(d: Driver, input: Record<string, unknown> = {}): Promise<Item[]> {
  return ok<{ items: Item[] }>(await d.call('needs-attention.list', input), `Needs attention over ${d.surface}`).items;
}

function mcpFor(who: string, clientId: string, place: string | null): Driver {
  const brand = h.world.brand(HARBOR_DIGITAL);
  const user = h.world.user(who);
  const token = async () => (await h.provider.issue({ host: brand.host, clientId, subject: user.subject, audience: ['shared-dcr-project'] })).accessToken;
  return mcpDriver({ registry: h.registry, client: h.client, fetch: h.fetch, host: brand.host, subAccountId: place === null ? null : sub(place), token });
}

async function deliver(paymentAccountId: string, event: { type: string; data: Record<string, unknown> }): Promise<void> {
  const payload = JSON.stringify({ id: `evt_${randomUUID()}`, type: event.type, data: event.data });
  const signature = createHmac('sha256', FAKE_SECRET).update(payload).digest('hex');
  const out = await h.anonymous(HARBOR_DIGITAL).driver('rest').call('payments.events.receive', { provider: 'fake', paymentAccountId, payload, signature });
  expect(out.ok, `the provider's ${event.type}: ${why(out)}`).toBe(true);
}

async function notReadyPaymentAccount(who: string, place: string | null, requirement: string): Promise<string> {
  const { account } = ok<{ account: { id: string } }>(await rest(who, place).call('payments.accounts.connect', { provider: 'fake' }), `${who} connecting a Payment account in ${place ?? 'the agency'}`);
  await deliver(account.id, { type: 'account.updated', data: { ready: false, requirements: [requirement], lossesCarriedBy: 'provider' } });
  return account.id;
}

interface AccountItems {
  paymentAccountId: string;
  keyId: string;
  keyName: string;
  topUpId: string;
}

let raising: Promise<AccountItems> | null = null;
function accountItems(): Promise<AccountItems> {
  raising ??= (async () => {
    const paymentAccountId = await notReadyPaymentAccount(OWNER, null, 'bank_account');
    const keyName = `Agency reporting ${tag()}`;
    const made = ok<{ id: string }>(
      await rest(OWNER, null).call('keys.create', { name: keyName, kind: 'master', expiresAt: new Date(h.clock.now() + 3 * 86_400_000).toISOString() }),
      'a master key of Harbor expiring in three days',
    );
    const clientId = `https://assistant.example/${randomUUID()}/client-metadata.json`;
    ok(await rest(OWNER, null).call('grants.create', { clientId, access: 'full', spendingCap: usd(20), accountScope: true }), "the Owner's assistant for the whole Account");
    const asked = await mcpFor(OWNER, clientId, null).call('wallet.topups.create', { amount: usd(50) });
    const topUpId = asked.ok ? null : (asked.error.approval?.id ?? null);
    if (topUpId === null) throw new Error(`the top-up past the cap asked no person: ${why(asked)}`);
    return { paymentAccountId, keyId: made.id, keyName, topUpId };
  })();
  return raising;
}

function accountOnes(items: readonly Item[], raised: AccountItems): string[] {
  const named: string[] = [];
  if (items.some((i) => i.kind === 'payments' && i.about?.id === raised.paymentAccountId)) named.push("Harbor's Payment account needs more details");
  if (items.some((i) => i.id === `key:${raised.keyId}`)) named.push("Harbor's master key expires soon");
  if (items.some((i) => i.about?.id === raised.topUpId)) named.push("an agent's Account-level Wallet top-up waits");
  return named;
}

let acmeAccount: Promise<string> | null = null;
const acmePayment = () => (acmeAccount ??= notReadyPaymentAccount(ACME_ADMIN, 'Acme', 'identity_document'));
const acmeItem = (items: readonly Item[], id: string) => items.find((i) => i.kind === 'payments' && i.about?.id === id) ?? null;

const ALL_THREE = ["Harbor's Payment account needs more details", "Harbor's master key expires soon", "an agent's Account-level Wallet top-up waits"];

describe("the Account's own items", () => {
  it('show in the agency view (Account scope), to the Owner', async () => {
    const raised = await accountItems();
    expect(accountOnes(await itemsOf(rest(OWNER, null)), raised)).toEqual(ALL_THREE);
  }, 5 * 60_000);

  const notInAcme = async (d: Driver): Promise<{ agency: string[]; acme: string[] }> => {
    const raised = await accountItems();
    return { agency: accountOnes(await itemsOf(rest(OWNER, null)), raised), acme: accountOnes(await itemsOf(d), raised) };
  };

  it("do not show inside Acme to Acme's own Admin, over REST", async () => {
    const seen = await notInAcme(rest(ACME_ADMIN, 'Acme'));
    expect(seen, JSON.stringify(seen)).toEqual({ agency: ALL_THREE, acme: [] });
  }, 5 * 60_000);

  it("do not show inside Acme to Acme's own Admin's assistant, over MCP", async () => {
    const seen = await notInAcme(mcp(ACME_ADMIN, 'Acme'));
    expect(seen, JSON.stringify(seen)).toEqual({ agency: ALL_THREE, acme: [] });
  }, 5 * 60_000);

  it("do not show inside Acme to Acme's own User, over REST and MCP (kept out by the User Role's rights here)", async () => {
    const overRest = await notInAcme(rest(ACME_USER, 'Acme'));
    expect(overRest, JSON.stringify(overRest)).toEqual({ agency: ALL_THREE, acme: [] });
    const overMcp = await notInAcme(mcp(ACME_USER, 'Acme'));
    expect(overMcp, JSON.stringify(overMcp)).toEqual({ agency: ALL_THREE, acme: [] });
  }, 5 * 60_000);

  it('do not show to agency staff looking inside Acme (the Owner), over REST', async () => {
    const seen = await notInAcme(rest(OWNER, 'Acme'));
    expect(seen, JSON.stringify(seen)).toEqual({ agency: ALL_THREE, acme: [] });
  }, 5 * 60_000);

  it('do not show to agency staff looking inside Acme (Harbor\'s Admin), over MCP', async () => {
    const seen = await notInAcme(mcp(HARBOR_ADMIN, 'Acme'));
    expect(seen, JSON.stringify(seen)).toEqual({ agency: ALL_THREE, acme: [] });
  }, 5 * 60_000);

  it("their fixes open the agency's own pages: payment settings (never Billing), API keys and Approvals", async () => {
    const raised = await accountItems();
    const items = await itemsOf(rest(OWNER, null));
    const payment = items.find((i) => i.kind === 'payments' && i.about?.id === raised.paymentAccountId);
    const key = items.find((i) => i.id === `key:${raised.keyId}`);
    const topUp = items.find((i) => i.about?.id === raised.topUpId);
    expect({ payment: payment?.fix.url, key: key?.fix.url, topUp: topUp?.fix.url }).toEqual({
      payment: '/agency/settings/payment-accounts',
      key: '/agency/settings/api-keys',
      topUp: '/agency/approvals',
    });
    for (const url of [payment?.fix.url, key?.fix.url, topUp?.fix.url]) expect(isAppPage(url ?? ''), `${url} is a page of the app`).toBe(true);
  }, 5 * 60_000);
});

it("in the agency view, the Owner's 'Open payment settings' on Harbor's item opens the agency's Payment accounts section", async () => {
  const raised = await accountItems();
  const item = (await itemsOf(rest(OWNER, null))).find((i) => i.kind === 'payments' && i.about?.id === raised.paymentAccountId);
  expect(item, 'the item is raised').toBeTruthy();
  const browser = await h.browser();
  const page = await browser.page({ as: OWNER, subAccount: null });
  await page.setViewportSize({ width: 1440, height: 900 });
  try {
    await page.goto('/agency');
    const row = page
      .getByRole('dialog')
      .getByTestId('needs-attention-list')
      .locator('li', { hasText: item?.detail ?? 'no such item' })
      .filter({ has: page.getByRole('button', { name: 'Open payment settings' }) });
    for (let tries = 0; tries < 3; tries += 1) {
      if (!(await page.getByRole('dialog').count())) await page.getByTestId('needs-attention').click({ timeout: WAIT });
      if (await row.first().waitFor({ state: 'visible', timeout: WAIT / 2 }).then(() => true, () => false)) break;
    }
    await row.first().getByRole('button', { name: 'Open payment settings' }).click();
    await page.getByTestId('agency-settings-section-payment-accounts').waitFor({ state: 'visible', timeout: WAIT });
    expect(new URL(page.url()).pathname).toBe('/agency/settings/payment-accounts');
  } finally {
    await page.close();
  }
}, 5 * 60_000);

describe("Acme's app, as Acme's own Admin", () => {
  type Page = Awaited<ReturnType<Awaited<ReturnType<Harness['browser']>>['page']>>;
  const pageAs = async (who: string, place: string | null): Promise<Page> => {
    const browser = await h.browser();
    const page = await browser.page({ as: who, subAccount: place });
    await page.setViewportSize({ width: 1440, height: 900 });
    return page;
  };

  const topBarAttention = async (page: Page, waitFor: string): Promise<string> => {
    const list = page.getByRole('dialog').getByTestId('needs-attention-list');
    const row = list.locator('li', { hasText: waitFor });
    for (let tries = 0; tries < 3; tries += 1) {
      if (!(await page.getByRole('dialog').count())) await page.getByTestId('needs-attention').click({ timeout: WAIT });
      if (await row.first().waitFor({ state: 'visible', timeout: WAIT / 2 }).then(() => true, () => false)) return (await list.textContent()) ?? '';
    }
    throw new Error(`Needs attention in the top bar shows no row "${waitFor}"; it shows: ${(await page.getByRole('dialog').first().textContent().catch(() => null)) ?? 'no popover'}`);
  };

  const homeAttention = async (page: Page) => {
    const home = page.getByTestId('module-home');
    await home.waitFor({ state: 'visible', timeout: WAIT });
    return {
      panel: await page.getByTestId('home-needs-attention').count(),
      listOnHome: await home.getByTestId('needs-attention-list').count(),
      nothingLine: await home.getByText(/nothing needs you/i).count(),
    };
  };

  it("on Acme's Home, the top bar's Needs attention shows Acme's own item and none of the Account's own items", async () => {
    const raised = await accountItems();
    const agency = await itemsOf(rest(OWNER, null));
    const payment = agency.find((i) => i.kind === 'payments' && i.about?.id === raised.paymentAccountId);
    const topUp = agency.find((i) => i.about?.id === raised.topUpId);
    expect(payment && topUp, 'the items are raised').toBeTruthy();
    const acmeId = await acmePayment();
    const acme = await until(async () => acmeItem(await itemsOf(rest(ACME_ADMIN, 'Acme')), acmeId), "Acme's own item", WAIT);
    expect(acme.detail, "Acme's own item is raised").toBeTruthy();
    expect(acme.detail, "Acme's own item reads other than Harbor's").not.toBe(payment?.detail);
    const shows = (text: string) => ({
      payment: text.includes(payment?.detail ?? '?'),
      key: text.includes(raised.keyName),
      topUp: text.includes(topUp?.title ?? '?'),
      acme: text.includes(acme.detail),
    });
    const page = await pageAs(ACME_ADMIN, 'Acme');
    try {
      await page.goto(`/s/${sub('Acme')}/home`);
      const topBar = await topBarAttention(page, acme.detail);
      expect(shows(topBar), topBar.slice(0, 600)).toEqual({ payment: false, key: false, topUp: false, acme: true });
    } finally {
      await page.close();
    }
  }, 5 * 60_000);

  it('Home draws no Needs attention of its own while the top bar\'s "!" lists the items waiting (Acme\'s own among them)', async () => {
    const acmeId = await acmePayment();
    const acme = await until(async () => acmeItem(await itemsOf(rest(ACME_ADMIN, 'Acme')), acmeId), "Acme's own item", WAIT);
    const page = await pageAs(ACME_ADMIN, 'Acme');
    try {
      await page.goto(`/s/${sub('Acme')}/home`);
      const topBar = await topBarAttention(page, acme.detail);
      expect(topBar, 'the "!" lists Acme\'s own item').toContain(acme.detail);
      await page.keyboard.press('Escape');
      await page.getByRole('dialog').waitFor({ state: 'detached', timeout: WAIT }).catch(() => undefined);
      expect(await homeAttention(page), (await page.getByTestId('module-home').innerText()).slice(0, 600)).toEqual({ panel: 0, listOnHome: 0, nothingLine: 0 });
    } finally {
      await page.close();
    }
  }, 5 * 60_000);

  it('Settings lists no "Agency" group inside an agency\'s Sub-account, to its own Admin or to the agency\'s Owner, and a single business keeps it', async () => {
    const agencyGroup = async (who: string, place = 'Acme'): Promise<number> => {
      const page = await pageAs(who, place);
      try {
        await page.goto(`/s/${sub(place)}/settings`);
        await page.getByTestId('settings-group-business').waitFor({ state: 'visible', timeout: WAIT });
        await page.waitForTimeout(3_000);
        return await page.getByTestId('settings-group-agency').count();
      } finally {
        await page.close();
      }
    };
    expect({ owner: await agencyGroup(OWNER), acmeAdmin: await agencyGroup(ACME_ADMIN), single: (await agencyGroup('Owner of Juniper', 'Juniper')) > 0 }).toEqual({ owner: 0, acmeAdmin: 0, single: true });
  }, 5 * 60_000);

  it.each([ACME_ADMIN, OWNER])('Reporting offers no "Agency report" tab to %s inside Acme', async (who) => {
    const page = await pageAs(who, 'Acme');
    try {
      await page.goto(`/s/${sub('Acme')}/reporting`);
      await page.getByTestId('reporting-page').waitFor({ state: 'visible', timeout: WAIT });
      await page.getByTestId('module-header').waitFor({ state: 'visible', timeout: WAIT });
      const tab = await page.getByTestId('module-tab-money-agency-report').count();
      let inMore = 0;
      if ((await page.getByTestId('module-tab-more').count()) > 0) {
        await page.getByTestId('module-tab-more').click();
        inMore = await page.getByRole('menuitem', { name: 'Agency report' }).count();
        await page.keyboard.press('Escape');
      }
      expect({ tab, inMore }).toEqual({ tab: 0, inMore: 0 });
    } finally {
      await page.close();
    }
  }, 5 * 60_000);
});

describe("a Sub-account's own item", () => {

  it('shows inside it, to its own Admin and to agency staff there, and its fix opens its own payment settings', async () => {
    const id = await acmePayment();
    const admin = acmeItem(await itemsOf(rest(ACME_ADMIN, 'Acme')), id);
    const owner = acmeItem(await itemsOf(rest(OWNER, 'Acme')), id);
    expect({ admin: admin?.subAccountId, owner: owner?.subAccountId }).toEqual({ admin: sub('Acme'), owner: sub('Acme') });
    expect(admin?.fix.url).toBe(`/s/${sub('Acme')}/settings/payment-accounts`);
    expect(isAppPage(admin?.fix.url ?? '')).toBe(true);
  }, 5 * 60_000);

  it("shows in the agency view's whole-Account list, and not inside another Sub-account", async () => {
    const id = await acmePayment();
    expect({
      whole: acmeItem(await itemsOf(rest(OWNER, null), { wholeAccount: true }), id) !== null,
      birch: acmeItem(await itemsOf(rest(OWNER, 'Birch')), id) !== null,
    }).toEqual({ whole: true, birch: false });
  }, 5 * 60_000);
});

describe("a User's own item", () => {
  const bounce = async (addresses: readonly string[]): Promise<void> => {
    const event = sesEvent(
      'Bounce',
      { messageId: `ses-${randomUUID()}`, ref: `platform-${randomUUID()}`, to: addresses },
      { bounceType: 'Permanent', bounceSubType: 'General', bouncedRecipients: addresses.map((emailAddress) => ({ emailAddress, action: 'failed', status: '5.1.1' })), feedbackId: `fb-${randomUUID()}` },
    );
    const answer = await h.fakes.aws.sns.publish(event);
    expect(answer.status, answer.body).toBe(200);
  };
  let bounced: Promise<void> | null = null;
  const bothBounced = () => (bounced ??= bounce([h.world.user(OWNER).email, h.world.user(ACME_ADMIN).email]));
  const bouncing = (items: readonly Item[]) => items.filter((i) => i.kind === 'own-email-bounced').map((i) => i.detail.match(/email to (\S+@\S+)$/)?.[1] ?? '?');

  it('their own address bouncing shows to them wherever they stand, and to no one else', async () => {
    await bothBounced();
    const owner = h.world.user(OWNER).email;
    const admin = h.world.user(ACME_ADMIN).email;
    expect({
      ownerAtAgency: bouncing(await itemsOf(rest(OWNER, null))),
      ownerInAcme: bouncing(await itemsOf(rest(OWNER, 'Acme'))),
      ownerInBirch: bouncing(await itemsOf(rest(OWNER, 'Birch'))),
      adminInAcme: bouncing(await itemsOf(rest(ACME_ADMIN, 'Acme'))),
      adminOverMcp: bouncing(await itemsOf(mcp(ACME_ADMIN, 'Acme'))),
      userInAcme: bouncing(await itemsOf(rest(ACME_USER, 'Acme'))),
    }).toEqual({ ownerAtAgency: [owner], ownerInAcme: [owner], ownerInBirch: [owner], adminInAcme: [admin], adminOverMcp: [admin], userInAcme: [] });
  }, 5 * 60_000);

  let held: Promise<string> | null = null;
  const heldGrant = () =>
    (held ??= (async () => {
      const clientId = `https://assistant.example/${randomUUID()}/client-metadata.json`;
      const grant = ok<{ id: string }>(await rest(OWNER, null).call('grants.create', { clientId, access: 'full', accountScope: true }), "the Owner's assistant for the whole Account");
      const { rowCount } = await h.pools.migrator.query(`UPDATE public.platform_objects SET data = data || jsonb_build_object('heldSince', $2::text) WHERE kind = 'grant' AND id = $1`, [
        grant.id,
        new Date(h.clock.now()).toISOString(),
      ]);
      expect(rowCount).toBe(1);
      return grant.id;
    })());

  it('their own Grant held after a restore shows to them wherever they stand, and to no one else', async () => {
    const id = await heldGrant();
    const has = (items: readonly Item[]) => items.some((i) => i.kind === 'grant-held-after-restore' && i.about?.id === id);
    expect({
      ownerAtAgency: has(await itemsOf(rest(OWNER, null))),
      ownerInAcme: has(await itemsOf(rest(OWNER, 'Acme'))),
      ownerInBirch: has(await itemsOf(rest(OWNER, 'Birch'))),
      harborAdmin: has(await itemsOf(rest(HARBOR_ADMIN, null))),
      acmeAdmin: has(await itemsOf(rest(ACME_ADMIN, 'Acme'))),
    }).toEqual({ ownerAtAgency: true, ownerInAcme: true, ownerInBirch: true, harborAdmin: false, acmeAdmin: false });
  }, 5 * 60_000);
});

describe('the hand-off item', () => {
  let raised: Promise<{ agentId: string; item: Item }> | null = null;
  const handOff = () =>
    (raised ??= (async () => {
      const agent = await draftAgent(h, `Front desk ${tag()}`, { instructions: { prompt: 'You answer for Acme.' }, tools: ['live-ai-agents.handoff'], handoff: { userId: null, agentIds: [] } });
      await onChannel(h, agent.id, (await acmeMain(h)).id);
      ok(await rest(ACME_ADMIN, 'Acme').call('live-ai-agents.publish', { id: agent.id }), 'publishing the agent');
      const ada = await person(h, 'Ada');
      await writesIn(h, ada, 'Can I talk to a person, please?', [{ tool: 'live-ai-agents.handoff', input: { to: 'person' } }, { text: 'Someone from the team will be with you.' }], 10_000);
      const item = await until(async () => (await itemsOf(rest(ACME_ADMIN, 'Acme'))).find((i) => i.kind === 'live-ai-agent' && i.about?.id === agent.id) ?? null, 'the hand-off item', WAIT);
      return { agentId: agent.id, item };
    })());

  it("is raised in Acme for its Admin, with the fix 'Pick who takes hand-offs' on the agent's own page", async () => {
    const { agentId, item } = await handOff();
    const fix = { label: item.fix.label, subAccountId: item.subAccountId, page: (item.fix.url ?? '').split(/[?#]/)[0], appPage: isAppPage(item.fix.url ?? '') };
    expect(fix, JSON.stringify(item.fix)).toEqual({ label: 'Pick who takes hand-offs', subAccountId: sub('Acme'), page: `/s/${sub('Acme')}/ai-agents/agents/${agentId}`, appPage: true });
  }, 5 * 60_000);

  it("its fix names the agent's hand-off setting (#handoff, or a section of handoff in the query)", async () => {
    const { item } = await handOff();
    const url = item.fix.url ?? '';
    expect(/#handoff$|[?&]section=handoff(&|#|$)/.test(url), url).toBe(true);
  }, 5 * 60_000);

  it("in the browser, the fix opens the agent's editor with the hand-off setting open", async () => {
    const { item } = await handOff();
    const browser = await h.browser();
    const page = await browser.page({ as: ACME_ADMIN, subAccount: 'Acme' });
    await page.setViewportSize({ width: 1440, height: 900 });
    try {
      await page.goto(item.fix.url ?? '/');
      const card = page.getByTestId('section-handoff');
      await card.waitFor({ state: 'visible', timeout: WAIT });
      await page.waitForTimeout(1_000);
      expect(await card.getAttribute('data-open')).toBe('true');
    } finally {
      await page.close();
    }
  }, 5 * 60_000);
});

describe("an agent's Account-level special price for Acme", () => {
  let asking: Promise<string> | null = null;
  const priceRequest = () =>
    (asking ??= (async () => {
      const owner = rest(OWNER, null);
      const { account } = ok<{ account: { id: string } }>(await owner.call('payments.accounts.connect', { provider: 'fake' }), "connecting Harbor's selling Payment account");
      await deliver(account.id, { type: 'account.updated', data: { requirements: [], ready: true, lossesCarriedBy: 'provider' } });
      const brandId = h.world.brand(HARBOR_DIGITAL).id;
      ok(await owner.call('brands.payment-account.set', { brandId, paymentAccountId: account.id }), 'Harbor Digital sells through it');
      const plan = ok<{ id: string }>(await owner.call('client-plans.create', { brandId, name: `Acme Plan ${tag()}`, price: usd(99), interval: 'month' }), 'a Client plan');
      const acme = sub('Acme');
      const seats = ok<{ subscription: { status: string } | null }>(await owner.call('client-plans.seats.get', { subAccountId: acme }), "Acme's plan");
      if (!seats.subscription || seats.subscription.status === 'ended' || seats.subscription.status === 'cancelling') {
        const { subscription } = ok<{ subscription: { id: string; paymentAccountId: string; price: { amountMicros: number; currency: string } } }>(
          await owner.call('client-plans.assign', { subAccountId: acme, clientPlanId: plan.id }),
          'putting Acme on the plan',
        );
        await deliver(subscription.paymentAccountId, { type: 'payment.succeeded', data: { paymentId: `pay_${randomUUID()}`, subscriptionId: subscription.id, amountMicros: subscription.price.amountMicros, currency: subscription.price.currency } });
      }
      const asked = await h.assistant(OWNER, { subAccount: null }).driver('mcp').call('client-plans.price-override.set', { subAccountId: acme, price: usd(1) });
      const id = asked.ok ? null : (asked.error.approval?.id ?? null);
      if (id === null) throw new Error(`the special price asked no person: ${why(asked)}`);
      return id;
    })());
  const has = async (d: Driver, id: string) => (await itemsOf(d)).some((i) => i.about?.id === id);

  it("shows in the agency view and not inside Acme, to Acme's own User or Admin (its right, Client plans' edit, is one the built-in User Role holds)", async () => {
    const id = await priceRequest();
    expect({
      agency: await has(rest(OWNER, null), id),
      acmeUser: await has(rest(ACME_USER, 'Acme'), id),
      acmeUserOverMcp: await has(mcp(ACME_USER, 'Acme'), id),
      acmeAdmin: await has(rest(ACME_ADMIN, 'Acme'), id),
    }).toEqual({ agency: true, acmeUser: false, acmeUserOverMcp: false, acmeAdmin: false });
  }, 5 * 60_000);
});
