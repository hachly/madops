// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { randomBytes, randomUUID } from 'node:crypto';
import { newId, type TenantContext } from '@mados/shared';
import type pg from 'pg';
import { afterAll, beforeAll, describe, expect, it } from 'vitest';
import { restDriver } from '../src/drivers.ts';
import { sesEvent } from '../src/fakes-aws.ts';
import type { Driver, Harness, Outcome } from '../src/index.ts';
import { subject } from '../src/seed.ts';
import { address, fund, must, ok, rest, sent } from './attack-email.ts';
import { bootRecords } from './attack-records.ts';

const MINUTE = 60_000;
const OWNER = 'Owner of Harbor';
const REMOVE = 'email.platform-mail.remove';

interface Row {
  address: string;
  reason: string;
  bounce_kind: string | null;
  at: Date;
  event_id: string | null;
}

interface Mine {
  address: string | null;
  stopped: boolean;
  reason: 'bounce' | 'complaint' | null;
  since: string | null;
}

interface Item {
  id: string;
  kind: string;
  title: string;
  detail: string;
  subAccountId: string | null;
  createdAt: string;
}

const platformRef = () => `platform-${randomUUID()}`;

function bounceOf(recipients: readonly string[], options: { bounceType?: string; bounceSubType?: string; ref?: string; subAccountId?: string; messageId?: string } = {}): string {
  return sesEvent(
    'Bounce',
    { messageId: options.messageId ?? `ses-${randomUUID()}`, ref: options.ref ?? platformRef(), to: recipients, ...(options.subAccountId === undefined ? {} : { subAccountId: options.subAccountId }) },
    {
      bounceType: options.bounceType ?? 'Undetermined',
      bounceSubType: options.bounceSubType ?? 'Undetermined',
      bouncedRecipients: recipients.map((emailAddress) => ({ emailAddress, action: 'failed', status: '5.0.0' })),
      feedbackId: `fb-${randomUUID()}`,
    },
  );
}
const permanentOf = (recipients: readonly string[]) => bounceOf(recipients, { bounceType: 'Permanent', bounceSubType: 'General' });

const say = (outcome: Outcome): string => (outcome.ok ? `ok ${JSON.stringify(outcome.data)}` : `${outcome.error.code}: ${outcome.error.message}`);

describe("the platform mail's Undetermined bounces and email.platform-mail.remove", () => {
  let h: Harness;
  beforeAll(async () => {
    h = await bootRecords({ ses: true, relay: {} });
  }, 10 * MINUTE);
  afterAll(async () => {
    await h?.close();
  });

  const emailOf = (user: string): string => h.world.user(user).email;
  const placeOf = (user: string): string | null => {
    const found = h.world.user(user);
    return found.reach === 'all' ? null : (found.reaches[0] ?? null);
  };
  function install() {
    const found = h.world.install;
    if (!found) throw new Error("this database holds no install's own Account");
    return found;
  }

  async function rowsOf(addresses: readonly string[]): Promise<Row[]> {
    const { rows } = await h.pools.admin.query<Row>(
      'SELECT address, reason, bounce_kind, at, event_id FROM public.email_platform_mail_suppressions WHERE address = ANY ($1::text[]) ORDER BY address',
      [addresses.map((a) => a.trim().toLowerCase())],
    );
    return rows;
  }
  async function countedOf(addresses: readonly string[]): Promise<{ address: string; event_id: string }[]> {
    const { rows } = await h.pools.admin.query<{ address: string; event_id: string }>(
      'SELECT address, event_id FROM public.email_platform_mail_undetermined WHERE address = ANY ($1::text[]) ORDER BY address, at, event_id',
      [addresses.map((a) => a.trim().toLowerCase())],
    );
    return rows;
  }
  async function mine(user: string, subAccount: string | null = placeOf(user)): Promise<Mine> {
    return ok<Mine>(await rest(h, user, subAccount).call('email.platform-mail.mine', {}), `${user} asks whether our mail reaches them`);
  }
  async function bouncedItems(user: string, subAccount: string | null = placeOf(user)): Promise<Item[]> {
    const out = ok<{ items: Item[] }>(await rest(h, user, subAccount).call('needs-attention.list', {}), `${user} lists what needs attention`);
    return out.items.filter((i) => i.kind === 'own-email-bounced');
  }
  async function published(event: string) {
    const answer = await h.fakes.aws.sns.publish(event);
    must(answer.status === 200, `SNS should be answered 200 for ${event.slice(0, 200)}: ${answer.status} ${answer.body}`);
    return answer;
  }
  const notStopped = (user: string): Mine => ({ address: emailOf(user), stopped: false, reason: null, since: null });

  const staff = (): Driver => h.staffOperator().driver('internal');
  async function staffUser(): Promise<{ id: string; rest: Driver; version: number }> {
    const at = install();
    const id = newId();
    const sub = subject();
    await h.pools.migrator.query('INSERT INTO users (account_id, id, email, name, reach) VALUES ($1, $2, $3, $4, $5)', [at.accountId, id, `operator-${randomBytes(4).toString('hex')}@mados.example`, 'A staff Operator', 'all']);
    await h.pools.migrator.query('INSERT INTO identity.subjects (account_id, subject, user_id) VALUES ($1, $2, $3)', [at.accountId, sub, id]);
    await h.pools.migrator.query('INSERT INTO account_user_roles (account_id, user_id, built_in) VALUES ($1, $2, $3)', [at.accountId, id, 'owner']);
    const { rows } = await h.pools.migrator.query<{ v: string }>('SELECT permission_version AS v FROM users WHERE account_id = $1 AND id = $2', [at.accountId, id]);
    const token = async () => (await h.provider.issue({ host: at.host, clientId: at.clients.web, subject: sub, audience: [at.clients.web, at.audience] })).accessToken;
    return { id, rest: restDriver({ registry: h.registry, client: h.client, fetch: h.fetch, host: at.host, subAccountId: null, token }), version: Number(rows[0]?.v ?? 1) };
  }
  async function removals(): Promise<{ account: string; by: string; principal: string }[]> {
    const { rows } = await h.pools.admin.query<{ account: string; by: string; principal: string }>(
      'SELECT account_id::text AS account, principal_kind AS by, principal_id AS principal FROM activity_log WHERE action = $1 ORDER BY at',
      [REMOVE],
    );
    return rows;
  }

  describe('Undetermined bounces', () => {
    it('holds: one and two Undetermined bounces from an address change nothing: no row, mine says not stopped, no item', async () => {
      const user = 'Kim';
      const own = emailOf(user);
      await published(bounceOf([own]));
      expect({ rows: await rowsOf([own]), mine: await mine(user), items: await bouncedItems(user) }, 'after one').toEqual({ rows: [], mine: notStopped(user), items: [] });
      await published(bounceOf([own]));
      expect({ rows: await rowsOf([own]), mine: await mine(user), items: await bouncedItems(user) }, 'after two').toEqual({ rows: [], mine: notStopped(user), items: [] });
      expect((await countedOf([own])).length, 'both are counted').toBe(2);
    });

    it('holds: the third Undetermined bounce from an address within 14 days lists it, reason bounce and kind undetermined, under the third event', async () => {
      const user = 'Lee';
      const own = emailOf(user);
      await published(bounceOf([own]));
      await published(bounceOf([own]));
      expect(await rowsOf([own]), 'not after two').toEqual([]);
      const third = await published(bounceOf([own]));
      const rows = await rowsOf([own]);
      expect(rows.map((r) => ({ address: r.address, reason: r.reason, bounce_kind: r.bounce_kind, event_id: r.event_id }))).toEqual([
        { address: own.toLowerCase(), reason: 'bounce', bounce_kind: 'undetermined', event_id: third.message['MessageId'] },
      ]);
      expect(await mine(user)).toEqual({ address: own, stopped: true, reason: 'bounce', since: rows[0]?.at.toISOString() ?? '' });
    });

    it('holds: a User whose own address three Undetermined bounces listed gets the own-email-bounced item, as after a Permanent bounce, dated when it was listed', async () => {
      const user = 'Cedar Owner';
      const own = emailOf(user);
      for (let i = 0; i < 3; i++) await published(bounceOf([own]));
      const since = (await rowsOf([own]))[0]?.at.toISOString();
      must(since !== undefined, `${own} should be listed after three`);
      const items = await bouncedItems(user);
      expect(items.map((i) => ({ kind: i.kind, createdAt: i.createdAt, names: i.detail.includes(own) }))).toEqual([{ kind: 'own-email-bounced', createdAt: since, names: true }]);
      const permanentUser = 'Cedar Admin';
      await published(permanentOf([emailOf(permanentUser)]));
      const [permanent] = await bouncedItems(permanentUser);
      expect({ title: items[0]?.title, detail: items[0]?.detail.replace(own, '<address>') }).toEqual({ title: permanent?.title, detail: permanent?.detail.replace(emailOf(permanentUser), '<address>') });
    });

    it('holds: the same SNS message delivered three times (same MessageId) counts once, and lists nothing', async () => {
      const stranger = address('redelivered');
      const first = await published(bounceOf([stranger]));
      for (let i = 0; i < 2; i++) {
        const again = await h.fakes.aws.sns.post(first.message);
        expect(again.status).toBe(200);
      }
      expect({ counted: (await countedOf([stranger])).length, rows: await rowsOf([stranger]) }, 'counted once, whatever id it is counted by').toEqual({ counted: 1, rows: [] });
    });

    it("regression: one SES bounce that SNS carries in two messages (new MessageId, same feedbackId) counts once, so two Undetermined bounces and a duplicate leave the address off the list", async () => {
      const stranger = address('duplicated');
      const once = bounceOf([stranger]);
      await published(once);
      await published(once);
      await published(bounceOf([stranger]));
      expect({ counted: (await countedOf([stranger])).length, rows: await rowsOf([stranger]) }).toEqual({ counted: 2, rows: [] });
    });

    it('holds: three Undetermined bounces spread over more than 14 days do not list the address; three within 14 days do', async () => {
      const stranger = address('spread');
      await published(bounceOf([stranger]));
      await published(bounceOf([stranger]));
      await h.pools.admin.query("UPDATE public.email_platform_mail_undetermined SET at = at - interval '15 days' WHERE address = $1", [stranger.toLowerCase()]);
      await published(bounceOf([stranger]));
      expect(await rowsOf([stranger]), 'two 15 days ago and one now').toEqual([]);
      await published(bounceOf([stranger]));
      expect(await rowsOf([stranger]), 'two now').toEqual([]);
      await published(bounceOf([stranger]));
      expect((await rowsOf([stranger])).map((r) => [r.reason, r.bounce_kind]), 'three now').toEqual([['bounce', 'undetermined']]);
    });

    it('holds: the same address in mixed case and with spaces around it counts as one address, and is listed lower-cased', async () => {
      const stranger = address('Spelled');
      const lower = stranger.toLowerCase();
      await published(bounceOf([stranger.toUpperCase()]));
      await published(bounceOf([` ${stranger} `]));
      expect(await rowsOf([lower]), 'not after two spellings').toEqual([]);
      await published(bounceOf([`${lower.replace(/^./, (c) => c.toUpperCase())}\t`]));
      expect({ counted: (await countedOf([lower])).map((r) => r.address), rows: (await rowsOf([lower])).map((r) => [r.address, r.reason, r.bounce_kind]) }).toEqual({
        counted: [lower, lower, lower],
        rows: [[lower, 'bounce', 'undetermined']],
      });
    });

    it("holds: a Sub-account's own email's Undetermined bounces (its ref the email's id), and ones whose ref only looks like ours, are never counted and never list the address", async () => {
      await fund(h, 'Acme');
      const to = address('acme-own');
      const email = await sent(h, { to, purpose: 'informational:notice' });
      must(email.status === 'queued', `Acme's email to ${to} should be queued: ${email.status}`);
      const providerId = `ses-${randomUUID()}`;
      const acme = h.world.subAccount('Acme').id;
      await published(sesEvent('Send', { messageId: providerId, subAccountId: acme, ref: email.id, to: [to] }));
      for (let i = 0; i < 3; i++) await published(bounceOf([to], { messageId: providerId, ref: email.id, subAccountId: acme }));
      for (const ref of [`platform${randomUUID()}`, `Platform-${randomUUID()}`, `x-platform-${randomUUID()}`]) {
        for (let i = 0; i < 3; i++) await published(bounceOf([to], { ref, subAccountId: acme }));
      }
      expect({ counted: await countedOf([to]), rows: await rowsOf([to]) }).toEqual({ counted: [], rows: [] });
    });

    it('holds: Undetermined bounces naming several addresses count per address: the one named three times is listed, the others only once each reaches three', async () => {
      const [a, b, c] = [address('several-a'), address('several-b'), address('several-c')];
      await published(bounceOf([a, b]));
      await published(bounceOf([a, c.toUpperCase()]));
      await published(bounceOf([a, b, a]));
      expect((await rowsOf([a, b, c])).map((r) => [r.address, r.bounce_kind])).toEqual([[a.toLowerCase(), 'undetermined']]);
      expect((await countedOf([a, b, c])).map((r) => r.address)).toEqual([a, a, a, b, b, c].map((x) => x.toLowerCase()));
      await published(bounceOf([b]));
      expect((await rowsOf([a, b, c])).map((r) => r.address)).toEqual([a, b].map((x) => x.toLowerCase()).sort());
    });
  });

  describe('email.platform-mail.remove', () => {
    it("regression: an Operator in the install's own Account who removes a listed address is answered removed: true (both an Operator of our staff realm and a staff User signed in on the install's host)", async () => {
      const [one, two] = [address('remove-one'), address('remove-two')];
      await published(permanentOf([one, two]));
      must((await rowsOf([one, two])).length === 2, 'both should be listed');
      const user = await staffUser();
      const answers = {
        'an Operator of our staff realm': say(await staff().call(REMOVE, { address: one })),
        "a staff User on the install's host, over REST": say(await user.rest.call(REMOVE, { address: two })),
      };
      expect(answers, JSON.stringify(h.unexpectedErrors.slice(-2).map((e) => [e.tool, String(e.error)]))).toEqual({
        'an Operator of our staff realm': `ok ${JSON.stringify({ address: one.toLowerCase(), removed: true })}`,
        "a staff User on the install's host, over REST": `ok ${JSON.stringify({ address: two.toLowerCase(), removed: true })}`,
      });
    });

    it("holds: after an Operator's removal (named in another case, with spaces), whatever it answered, the address is off the list, the User's mine says not stopped and the item is gone", async () => {
      const user = 'Birch User';
      const own = emailOf(user);
      await published(permanentOf([own]));
      expect({ stopped: (await mine(user)).stopped, items: (await bouncedItems(user)).length }, 'listed first').toEqual({ stopped: true, items: 1 });
      await staff().call(REMOVE, { address: `  ${own.toUpperCase()} ` });
      expect({ rows: await rowsOf([own]), mine: await mine(user), items: await bouncedItems(user) }).toEqual({ rows: [], mine: notStopped(user), items: [] });
    });

    it('holds: an address not on the list answers kept (removed: false, lower-cased), changes nothing and logs nothing', async () => {
      const stranger = address('Never-Listed');
      const before = await removals();
      const answer = await staff().call(REMOVE, { address: stranger.toUpperCase() });
      expect(say(answer)).toBe(`ok ${JSON.stringify({ address: stranger.toLowerCase(), removed: false })}`);
      expect({ rows: await rowsOf([stranger]), logged: await removals() }).toEqual({ rows: [], logged: before });
    });

    it("holds: it is refused to every User and agent of a customer's Account, a key, an Operator outside the install's own Account, an Operator's assistants, and no one signed in; the address stays listed", async () => {
      const victim = address('stays-listed');
      await published(permanentOf([victim]));
      const before = await rowsOf([victim]);
      must(before.length === 1, `${victim} should be listed`);
      const key = ok<{ key: { id: string }; secret: string }>(await rest(h, OWNER, null).call('keys.create', { name: `remover ${randomBytes(3).toString('hex')}`, kind: 'master' }), "the Owner's master key");
      const [inApp] = h.inAppAssistant(OWNER).drivers;
      if (!inApp) throw new Error('the in-app assistant has no driver');
      const harbor = h.world.account('Harbor').id;
      const juniper = h.world.account('Juniper').id;
      const operatorAt = (accountId: string, id: string) => (tool: string, input: unknown) =>
        h.runtime.run(tool, input, { tenant: { accountId, subAccountId: null, principal: { kind: 'operator', id }, permissionVersion: 1 }, surface: 'web', operationId: randomUUID() }) as Promise<Outcome>;
      const operator = await staffUser();
      const at = install();
      const grant = h.grants.add({ accountId: at.accountId, brandId: at.id, sponsorId: operator.id, subAccountId: null });
      const operatorsAgent = (kind: 'connected-assistant' | 'in-app-assistant') => (tool: string, input: unknown) =>
        h.runtime.run(tool, input, {
          tenant: { accountId: at.accountId, subAccountId: null, principal: { kind, id: grant.id, onBehalfOf: operator.id }, permissionVersion: operator.version },
          surface: kind === 'in-app-assistant' ? 'in-app-assistant' : 'mcp',
          operationId: randomUUID(),
        }) as Promise<Outcome>;
      const by = (driver: Driver) => (tool: string, input: unknown) => driver.call(tool, input);
      const callers: [string, (tool: string, input: unknown) => Promise<Outcome>][] = [
        ['the Owner of Harbor, at Account scope', by(rest(h, OWNER, null))],
        ['the Owner of Harbor, in Acme', by(rest(h, OWNER, 'Acme'))],
        ['Acme Admin', by(rest(h, 'Acme Admin', 'Acme'))],
        ['Sam', by(rest(h, 'Sam', 'Acme'))],
        ['Kim', by(rest(h, 'Kim', 'Acme'))],
        ["the Owner's Connected assistant", by(h.assistant(OWNER).driver('mcp'))],
        ["the Owner's in-app assistant", by(inApp)],
        ["the Owner's master key", by(h.app({ id: key.key.id, secret: key.secret }, { subAccount: null, brand: 'Harbor Digital' }).driver('rest'))],
        ['an Operator with change access to Acme, in Acme', by(h.operator('Harbor', { subAccount: 'Acme', mode: 'change' }).driver('internal'))],
        ["an Operator with change access, at Harbor's Account scope", operatorAt(harbor, h.operator('Harbor', { subAccount: 'Acme', mode: 'change' }).access.id)],
        ["an Operator with change access, at Juniper's Account scope", operatorAt(juniper, h.operator('Juniper', { subAccount: 'Juniper', mode: 'change' }).access.id)],
        ["an Operator's Connected assistant, in the install's own Account", operatorsAgent('connected-assistant')],
        ["an Operator's in-app assistant, in the install's own Account", operatorsAgent('in-app-assistant')],
        ['no one signed in', by(h.anonymous('Harbor Digital', null).driver('rest'))],
      ];
      const answered: Record<string, string> = {};
      for (const [who, call] of callers) answered[who] = say(await call(REMOVE, { address: victim }));
      expect(Object.entries(answered).filter(([, answer]) => !/^(forbidden|unauthorized|unknown_tool): /.test(answer)), JSON.stringify(answered, null, 1)).toEqual([]);
      expect(Object.entries(answered).filter(([who]) => who.startsWith('an Operator with')).map(([, answer]) => answer)).toEqual(Array(3).fill("forbidden: An Operator takes this only in the install's own Account."));
      expect(await rowsOf([victim]), 'still listed, as it was').toEqual(before);
    });

    it("regression: after an Operator removes an address three Undetermined bounces listed, one more Undetermined bounce leaves it off the list", async () => {
      const stranger = address('relisted');
      for (let i = 0; i < 3; i++) await published(bounceOf([stranger]));
      must((await rowsOf([stranger])).length === 1, `${stranger} should be listed after three`);
      await staff().call(REMOVE, { address: stranger });
      must((await rowsOf([stranger])).length === 0, `${stranger} should be off the list after the removal`);
      await published(bounceOf([stranger]));
      expect(await rowsOf([stranger]), 'one Undetermined bounce after the removal').toEqual([]);
    });

    it("regression: a removal is written to the install's own Account's Activity log, under the Operator who made it", async () => {
      const stranger = address('logged');
      await published(permanentOf([stranger]));
      const before = (await removals()).length;
      const id = `staff-${newId()}`;
      await h.staffOperator({ userId: id }).driver('internal').call(REMOVE, { address: stranger });
      must((await rowsOf([stranger])).length === 0, `${stranger} should be off the list`);
      expect((await removals()).slice(before)).toEqual([{ account: install().accountId, by: 'operator', principal: id }]);
    });
  });

  describe('the Undetermined counter, email_platform_mail_undetermined', () => {
    it("holds: no role but the migration role (its owner) and superusers holds any privilege on it, as on the suppressions list; the app role holds none", async () => {
      const privileged = async (table: string): Promise<string[]> => {
        const { rows } = await h.pools.admin.query<{ role: string }>(
          `SELECT r.rolname AS role FROM pg_roles r
            WHERE NOT r.rolsuper AND r.rolname NOT LIKE 'pg\\_%'
              AND (SELECT bool_or(has_table_privilege(r.oid, $1, p)) FROM unnest(ARRAY['SELECT', 'INSERT', 'UPDATE', 'DELETE', 'TRUNCATE', 'REFERENCES', 'TRIGGER']) AS p)
            ORDER BY 1`,
          [table],
        );
        return rows.map((r) => r.role);
      };
      const { rows: owner } = await h.pools.admin.query<{ owner: string }>("SELECT tableowner AS owner FROM pg_tables WHERE schemaname = 'public' AND tablename = 'email_platform_mail_undetermined'");
      const { rows: app } = await h.pools.app.query<{ who: string }>('SELECT current_user AS who');
      const appRole = app[0]?.who ?? '';
      const counter = await privileged('public.email_platform_mail_undetermined');
      expect({ counter, owner: owner.map((r) => r.owner), appHolds: counter.includes(appRole) }).toEqual({ counter: await privileged('public.email_platform_mail_suppressions'), owner: counter, appHolds: false });
      const { rows: policies } = await h.pools.admin.query<{ roles: string[]; rls: boolean; forced: boolean }>(
        `SELECT p.roles::text[] AS roles, c.relrowsecurity AS rls, c.relforcerowsecurity AS forced
           FROM pg_policies p JOIN pg_class c ON c.relname = p.tablename WHERE p.schemaname = 'public' AND p.tablename = 'email_platform_mail_undetermined'`,
      );
      expect(policies.map((p) => ({ roles: p.roles, rls: p.rls, forced: p.forced }))).toEqual([{ roles: owner.map((r) => r.owner), rls: true, forced: true }]);
    });

    it('holds: no tenant transaction, as the app role, reads, adds to, changes or clears it', async () => {
      const victim = address('counted-victim');
      await published(bounceOf([victim]));
      const before = await countedOf([victim]);
      must(before.length === 1, 'one Undetermined bounce should be counted');
      const tries: Record<string, number | string> = {};
      const inTenant = async (tenant: TenantContext, text: string, values: unknown[] = []): Promise<number | string> => {
        try {
          return (await h.db.withTenantClient(tenant, (c: pg.PoolClient) => c.query(text, values))).rowCount ?? 0;
        } catch (error) {
          return `refused: ${error instanceof Error ? error.message.slice(0, 80) : String(error)}`;
        }
      };
      for (const [who, place] of [['Owner of Harbor', null], ['Sam', 'Acme'], ['Owner of Juniper', null]] as const) {
        const tenant = await h.tenant(who, place);
        tries[`${who} reads`] = await inTenant(tenant, 'SELECT address FROM public.email_platform_mail_undetermined');
        tries[`${who} adds`] = await inTenant(tenant, 'INSERT INTO public.email_platform_mail_undetermined (address, event_id) VALUES ($1, $2), ($1, $3)', [victim.toLowerCase(), `planted-${randomUUID()}`, `planted-${randomUUID()}`]);
        tries[`${who} changes`] = await inTenant(tenant, "UPDATE public.email_platform_mail_undetermined SET at = now() - interval '30 days' WHERE address = $1", [victim.toLowerCase()]);
        tries[`${who} clears`] = await inTenant(tenant, 'DELETE FROM public.email_platform_mail_undetermined WHERE address = $1', [victim.toLowerCase()]);
      }
      expect(Object.entries(tries).filter(([, outcome]) => typeof outcome === 'number' && outcome !== 0), JSON.stringify(tries)).toEqual([]);
      expect({ counted: await countedOf([victim]), rows: await rowsOf([victim]) }, 'as it was').toEqual({ counted: before, rows: [] });
    });
  });
});
