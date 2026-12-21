// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { fixturePermissionCheck } from '../src/rust-permissions.ts';
import type { AnyTool, PermissionCheck } from '@mados/tools';
import { afterEach, describe, expect, it } from 'vitest';
import { defaultTools, type Harness, type ToolDeps } from '../src/index.ts';
import {
  bootAccount,
  brandsStayInTheirAccount,
  domainNeedsProof,
  lockedSettingHolds,
  switchedOffLeavesMenu,
  withdrawnOfferStays,
  type AccountHarness,
} from './attack-account.ts';

let open: AccountHarness | null = null;
afterEach(async () => {
  await open?.drop();
  open = null;
});

type Break = (tool: AnyTool, deps: ToolDeps) => AnyTool;

async function broken(breaks: Record<string, Break>): Promise<AccountHarness> {
  open = await bootAccount({ tools: (deps) => defaultTools(deps).map((tool) => breaks[tool.name]?.(tool, deps) ?? tool) });
  return open;
}

const listsEveryAccount: Break = (tool, deps) => ({
  ...tool,
  handler: async (input, context) => {
    const out = (await tool.handler(input, context)) as { brands: Record<string, unknown>[] };
    const model = out.brands[0];
    if (!model) return out;
    const { rows } = await deps.pools.migrator.query<{ id: string; name: string }>('SELECT id, name FROM brands WHERE account_id <> $1', [context.tenant.accountId]);
    return { brands: [...out.brands, ...rows.map((r) => ({ ...model, id: r.id, name: r.name, isDefault: false, subAccountIds: [] }))] };
  },
});

const ignoresLocks: Break = (tool) => ({
  ...tool,
  handler: (input, context) => tool.handler(input, { ...context, tenant: { ...context.tenant, subAccountId: null } }),
});

const forgetsSwitches: Break = (tool) => ({
  ...tool,
  handler: async (input, context) => ({ ...((await tool.handler(input, context))), features: [] }),
});

function switchesForgotten(h: () => Harness | null): (inner: PermissionCheck) => PermissionCheck {
  let made: PermissionCheck | null = null;
  return (inner) => ({
    check(request) {
      if (request.tenant.principal.kind !== 'user') return inner.check(request);
      const harness = h();
      if (!harness) throw new Error('the harness is not booted');
      made ??= fixturePermissionCheck({ db: harness.db, sources: { switches: { off: () => Promise.resolve([]) } } });
      return made.check(request);
    },
  });
}

const acceptsWithdrawn: Break = (tool, deps) => ({
  ...tool,
  handler: async (input, context) => {
    const id = (input as { id: string }).id;
    const { rows } = await deps.pools.migrator.query<{ client_id: string; from_account_id: string; to_account_id: string; status: string }>(
      'SELECT client_id, from_account_id, to_account_id, status FROM handovers WHERE id = $1 AND account_id = $2',
      [id, context.tenant.accountId],
    );
    const row = rows[0];
    if (row?.status === 'cancelled') {
      await deps.pools.migrator.query("UPDATE handovers SET status = 'open' WHERE id = $1", [id]);
      await deps.pools.migrator.query('INSERT INTO tenancy.sub_account_moves (sub_account_id, account_id, to_account_id) VALUES ($1, $2, $3) ON CONFLICT DO NOTHING', [
        row.client_id,
        row.from_account_id,
        row.to_account_id,
      ]);
    }
    return tool.handler(input, context);
  },
});

function trustsItself(h: AccountHarness): void {
  const dns = h.fakes.dns;
  const real = dns.lookup.bind(dns);
  dns.lookup = async (type, host) => {
    if (type !== 'TXT' || !host.startsWith('_brand-verify.')) return real(type, host);
    const { rows } = await h.pools.migrator.query<{ token: string }>('SELECT token FROM brand_domains WHERE host = $1 AND removed_at IS NULL', [host.slice('_brand-verify.'.length)]);
    return rows.map((r) => r.token);
  };
}

describe('the Account and Brands attack checks catch broken stacks', () => {
  it("brandsStayInTheirAccount catches a Brand list that shows every Account's Brands", async () => {
    const h = await broken({ 'brands.list': listsEveryAccount });
    await expect(brandsStayInTheirAccount(h)).rejects.toThrow(/Kestrel lists Harbor's Brand over rest/);
  });

  it("lockedSettingHolds catches a Sub-account update that never checks the Account's locks", async () => {
    const h = await broken({ 'clients.update': ignoresLocks });
    await expect(lockedSettingHolds(h)).rejects.toThrow(/Acme's Admin renamed Acme over rest though Harbor locked its name: ok/);
  });

  it('switchedOffLeavesMenu catches a permission check whose module switches answer none, beside a seats read that forgets them', async () => {
    let h: AccountHarness | null = null;
    h = await bootAccount({
      tools: (deps) => defaultTools(deps).map((tool) => (tool.name === 'client-plans.seats.get' ? forgetsSwitches(tool, deps) : tool)),
      permissions: switchesForgotten(() => h),
    });
    open = h;
    await expect(switchedOffLeavesMenu(h)).rejects.toThrow(/menu shows Reputation, which Harbor switched off for Acme/);
  });

  it('withdrawnOfferStays catches an acceptance that ignores a withdrawal', async () => {
    const h = await broken({ 'handovers.accept': acceptsWithdrawn });
    await expect(withdrawnOfferStays(h)).rejects.toThrow(/Kestrel accepted a withdrawn offer: ok/);
  });

  it('domainNeedsProof catches a DNS lookup that answers with the expected value itself', async () => {
    const h = await broken({});
    trustsItself(h);
    await expect(domainNeedsProof(h)).rejects.toThrow(/verified with no ownership record over rest: ok/);
  });
});
