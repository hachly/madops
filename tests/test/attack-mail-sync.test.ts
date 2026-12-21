// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { randomUUID } from 'node:crypto';
import { secrets } from '@mados/db';
import { createMailSync } from '@mados/mail-sync';
import { afterAll, beforeAll, describe, expect as vitestExpect, it } from 'vitest';
import type { Harness } from '../src/index.ts';
import {
  ADMIN,
  BIRCH_ADMIN,
  DAY,
  HOUR,
  KIM_MAILBOX,
  OWNER,
  SAM_MAILBOX,
  adaAt,
  arrives,
  bootMailSync,
  code,
  connected,
  conversations,
  count,
  defaultSender,
  fake,
  kimBox,
  mailboxNow,
  ok,
  poll,
  rest,
  said,
  samBox,
  seen,
  signInOf,
  stamp,
  synced,
  tenant,
  type Mailbox,
} from './attack-mail-sync.ts';
import { signInState } from './attack-email.ts';

let h: Harness;
beforeAll(async () => {
  h = await bootMailSync();
}, 300_000);
afterAll(async () => {
  await h.close();
});

function must(condition: unknown, message: string): asserts condition {
  if (!condition) throw new Error(message);
}

const place = (name: string) => h.world.subAccount(name);
const harbor = () => h.world.account('Harbor').id;
const user = (name: string) => ({ kind: 'user' as const, id: h.world.user(name).id });
const TOKEN_PURPOSE = 'mail-sync.refresh-token';

async function attempt(ctx: ReturnType<typeof tenant>, sql: string, params: unknown[] = []): Promise<string> {
  try {
    await h.db.withTenantClient(ctx, (c) => c.query(sql, params));
    return 'ran';
  } catch (error) {
    return error instanceof Error ? error.message : String(error);
  }
}

describe('tenancy', () => {
  it('the mail_sync schema has forced row-level security, a policy for the migration role alone, and nothing granted to the app role or anyone else', async () => {
    const { rows: tables } = await h.pools.migrator.query<{ name: string; rls: boolean; forced: boolean; acl: string | null }>(
      `SELECT c.relname AS name, c.relrowsecurity AS rls, c.relforcerowsecurity AS forced, c.relacl::text AS acl
       FROM pg_class c JOIN pg_namespace n ON n.oid = c.relnamespace WHERE n.nspname = 'mail_sync' AND c.relkind IN ('r', 'p') ORDER BY 1`,
    );
    vitestExpect(tables.map((t) => t.name)).toEqual(['cleanups', 'sends', 'sign_ins']);
    for (const t of tables) must(t.rls && t.forced, `mail_sync.${t.name} has forced row-level security: ${JSON.stringify(t)}`);
    const { rows: policies } = await h.pools.migrator.query<{ table: string; name: string; roles: string }>(
      `SELECT tablename AS table, policyname AS name, roles::text AS roles FROM pg_policies WHERE schemaname = 'mail_sync' ORDER BY 1, 2`,
    );
    vitestExpect(policies).toEqual([
      { table: 'cleanups', name: 'migrator_all', roles: '{mados_migrator}' },
      { table: 'sends', name: 'migrator_all', roles: '{mados_migrator}' },
      { table: 'sign_ins', name: 'migrator_all', roles: '{mados_migrator}' },
    ]);
    const { rows: grants } = await h.pools.migrator.query<{ who: string; what: string }>(
      `SELECT coalesce(r.rolname, 'PUBLIC') AS who, a.privilege_type AS what
       FROM pg_class c JOIN pg_namespace n ON n.oid = c.relnamespace, aclexplode(coalesce(c.relacl, acldefault('r', c.relowner))) a
       LEFT JOIN pg_roles r ON r.oid = a.grantee
       WHERE n.nspname = 'mail_sync' AND a.grantee <> c.relowner`,
    );
    vitestExpect(grants, 'no role but the owner holds a right to the tables').toEqual([]);
    const { rows: schema } = await h.pools.migrator.query<{ usage: boolean }>("SELECT has_schema_privilege('mados_app', 'mail_sync', 'USAGE') AS usage");
    vitestExpect(schema[0]?.usage, 'the app role may not even look into the schema').toBe(false);
    const contexts = [tenant(harbor(), place('Acme').id, user('Sam')), tenant(harbor(), place('Acme').id, user(ADMIN)), tenant(harbor(), null, user(OWNER))];
    for (const ctx of contexts) {
      for (const sql of ['SELECT * FROM mail_sync.sign_ins', 'SELECT * FROM mail_sync.sends', 'SELECT * FROM mail_sync.cleanups', "UPDATE mail_sync.sign_ins SET status = 'live'", 'DELETE FROM mail_sync.sends', 'DELETE FROM mail_sync.cleanups']) {
        const met = await attempt(ctx, sql);
        must(/permission denied/i.test(met), `${sql} as ${ctx.principal.id} at ${ctx.subAccountId ?? 'Account scope'}: ${met}`);
      }
    }
  });

  it("a sign-in's refresh token is sealed at its mailbox's own place: Birch's transactions do not see it, no row holds it in the clear, and a disconnect deletes it", async () => {
    const address = `sam.token.${stamp()}@acme.example`;
    const box = await connected(h, 'Sam', 'gmail', address);
    const signIn = await signInOf(h, box.id);
    vitestExpect({ sub: signIn.sub_account_id, account: signIn.account_id, status: signIn.status }).toEqual({ sub: place('Acme').id, account: harbor(), status: 'live' });
    const tokenId = signIn.refresh_token_id;
    must(tokenId !== null, 'the sign-in keeps a refresh token');
    const service = { kind: 'system' as const, id: 'mail-sync' };
    const token = await h.db.withTenantClient(tenant(harbor(), place('Acme').id, service), (c) => secrets.get(c, tokenId, TOKEN_PURPOSE));
    must(typeof token === 'string' && token.length > 10, 'the service opens it at Acme');
    const { rows: stored } = await h.pools.migrator.query<{ purpose: string; sub: string; row: string }>(
      'SELECT purpose, sub_account_id::text AS sub, to_jsonb(s)::text AS row FROM secrets.secrets s WHERE id = $1',
      [tokenId],
    );
    vitestExpect(stored.map((s) => [s.purpose, s.sub])).toEqual([[TOKEN_PURPOSE, place('Acme').id]]);
    must(!stored[0]?.row.includes(token), 'the secrets row holds no plaintext');
    const { rows: plain } = await h.pools.migrator.query<{ n: number }>(
      "SELECT count(*)::int AS n FROM mail_sync.sign_ins s WHERE to_jsonb(s)::text LIKE '%' || $1 || '%'",
      [token],
    );
    vitestExpect(plain[0]?.n, 'no sign-in row holds the token').toBe(0);
    for (const who of [service, user(BIRCH_ADMIN)]) {
      const there = await h.db.withTenantClient(tenant(harbor(), place('Birch').id, who), async (c) => ({
        rows: (await c.query<{ n: number }>('SELECT count(*)::int AS n FROM secrets.secrets WHERE id = $1', [tokenId])).rows[0]?.n,
        opened: await secrets.get(c, tokenId, TOKEN_PURPOSE).catch((error: unknown) => `threw ${String(error)}`),
      }));
      vitestExpect(there, `Birch as ${who.kind} ${who.id}`).toEqual({ rows: 0, opened: null });
    }
    ok(await rest(h, 'Sam').call('mailboxes.disconnect', { id: box.id }), 'Sam disconnects it');
    await h.engine?.settle();
    const { rows: left } = await h.pools.migrator.query<{ n: number }>('SELECT count(*)::int AS n FROM secrets.secrets WHERE id = $1', [tokenId]);
    vitestExpect(left[0]?.n, 'the disconnect deletes the token').toBe(0);
    const after = await h.pools.migrator.query<{ status: string; refresh_token_id: string | null }>('SELECT status, refresh_token_id::text FROM mail_sync.sign_ins WHERE ref = $1', [signIn.ref]);
    vitestExpect(after.rows).toEqual([{ status: 'released', refresh_token_id: null }]);
  });

  it("Microsoft's rotated refresh tokens leave none behind: every mail-sync secret is a live sign-in's own", async () => {
    const box = await kimBox(h);
    await h.clock.advance(2 * HOUR);
    const ada = await adaAt(h);
    const text = `After the token lapsed ${stamp()}`;
    await fake(h, 'outlook').deliver(KIM_MAILBOX, { from: ada.address, subject: text, text });
    await arrives(h, ada.id, 'Kim', text);
    await synced(h, 'Kim', box);
    const { rows } = await h.pools.migrator.query<{ id: string; owner: string | null }>(
      `SELECT s.id::text, (SELECT g.ref FROM mail_sync.sign_ins g WHERE g.refresh_token_id = s.id) AS owner
       FROM secrets.secrets s WHERE s.purpose = $1`,
      [TOKEN_PURPOSE],
    );
    must(rows.length > 0, 'some mail-sync secrets exist');
    const orphans = rows.filter((r) => r.owner === null);
    vitestExpect(orphans, 'mail-sync secrets no sign-in keeps').toEqual([]);
  });

  it("email_mailbox_mail: another Sub-account's transactions neither read nor write Acme's rows, and nobody may change a row", async () => {
    await samBox(h);
    const ada = await adaAt(h);
    const s = `Noted mail ${stamp()}`;
    await fake(h, 'gmail').deliver(SAM_MAILBOX, { from: ada.address, subject: s, text: s });
    await arrives(h, ada.id, 'Sam', s);
    const acme = place('Acme');
    const { rows } = await h.pools.migrator.query<{ n: number }>('SELECT count(*)::int AS n FROM email_mailbox_mail WHERE sub_account_id = $1', [acme.id]);
    must((rows[0]?.n ?? 0) > 0, "Acme's synced mail is noted");
    const birch = tenant(harbor(), place('Birch').id, user(BIRCH_ADMIN));
    const read = await h.db.withTenantClient(birch, async (c) => (await c.query<{ n: number }>('SELECT count(*)::int AS n FROM email_mailbox_mail WHERE sub_account_id = $1', [acme.id])).rows[0]?.n);
    vitestExpect(read, "Birch reads none of Acme's").toBe(0);
    const insert = await attempt(
      birch,
      `INSERT INTO email_mailbox_mail (sub_account_id, account_id, mailbox_id, provider_id, folder, at)
       SELECT sub_account_id, account_id, id, 'forged', 'inbox', now() FROM email_mailboxes LIMIT 1`,
    );
    must(insert === 'ran' || /row-level security|violates|permission/i.test(insert), insert);
    const named = await attempt(
      birch,
      `INSERT INTO email_mailbox_mail (sub_account_id, account_id, mailbox_id, provider_id, folder, at) VALUES ($1, $2, gen_random_uuid(), 'forged', 'inbox', now())`,
      [acme.id, harbor()],
    );
    must(/row-level security|violates|permission/i.test(named), `Birch writes a row naming Acme: ${named}`);
    for (const ctx of [tenant(harbor(), acme.id, user('Sam')), tenant(harbor(), acme.id, user(ADMIN))]) {
      const changed = await attempt(ctx, "UPDATE email_mailbox_mail SET conversation_message_id = NULL WHERE provider_id <> ''");
      must(/permission denied/i.test(changed), `the app changes a noted message: ${changed}`);
    }
  });

  it("another User's private mailbox keeps its sync state and backlog to itself, in Acme and from Birch", async () => {
    const box = await samBox(h);
    for (const [who, sub] of [['Kim', 'Acme'], [BIRCH_ADMIN, 'Birch']] as const) {
      const out = await rest(h, who, sub).call('mailboxes.sync-status', { id: box.id });
      must(code(out) === 'not_found', `${who} in ${sub} reads the sync state of Sam's private mailbox: ${said(out)}`);
    }
  });

  it('mail_sync.* and email_mailbox_mail move with their Sub-account, and no tenant table lacks a rule', async () => {
    const { rows } = await h.pools.migrator.query<{ relation: string; rule: string }>(
      "SELECT relation, rule FROM tenancy.move_rules WHERE relation IN ('mail_sync.*', 'public.email_mailbox_mail') ORDER BY 1",
    );
    vitestExpect(rows).toEqual([
      { relation: 'mail_sync.*', rule: 'moves' },
      { relation: 'public.email_mailbox_mail', rule: 'moves' },
    ]);
    const { rows: missing } = await h.pools.migrator.query<{ t: string }>('SELECT t FROM tenancy.tables_without_move_rule() t');
    vitestExpect(missing).toEqual([]);
  });

  it("regression: Kim and the Admin see a conversation with Ada, unread and freshly active, that only Sam's private mail made", async () => {
    await samBox(h);
    const ada = await adaAt(h);
    const timeline = async (who: string) => JSON.stringify(ok(await rest(h, who).call('records.timeline.list', { recordId: ada.id }), `${who} reads Ada's timeline`));
    const before = { kim: await timeline('Kim'), admin: await timeline(ADMIN) };
    const s = `Private hint ${stamp()}`;
    await fake(h, 'gmail').deliver(SAM_MAILBOX, { from: ada.address, subject: s, text: 'For Sam alone' });
    await arrives(h, ada.id, 'Sam', s);
    for (const who of ['Kim', ADMIN]) {
      const list = await conversations(h, ada.id, who);
      must(list.length === 0, `${who} sees a conversation with Ada that only Sam's private email made: ${JSON.stringify(list).slice(0, 800)}`);
    }
    vitestExpect({ kim: await timeline('Kim'), admin: await timeline(ADMIN) }, "Ada's timeline is as it was for Kim and the Admin").toEqual(before);
  });

  it("the Admin's Activity log does not show that Sam's private mailbox took an email", async () => {
    await samBox(h);
    const ada = await adaAt(h);
    const s = `Logged privately ${stamp()}`;
    await fake(h, 'gmail').deliver(SAM_MAILBOX, { from: ada.address, subject: s, text: 'For Sam alone' });
    const mine = await arrives(h, ada.id, 'Sam', s);
    const log = JSON.stringify(ok(await rest(h, ADMIN).call('activity-log.list', { recordId: ada.id, limit: 200 }), "the Admin reads Ada's Activity log"));
    must(!log.includes(mine.id), `the Admin's Activity log names the private message: ${log.slice(Math.max(0, log.indexOf(mine.id) - 600), log.indexOf(mine.id) + 300)}`);
  });

  it('mail Sam writes inside Gmail, and mail his mailbox takes while it needs reconnecting, stays his alone', async () => {
    const address = `sam.private.${stamp()}@acme.example`;
    const box = await connected(h, 'Sam', 'gmail', address);
    const ada = await adaAt(h);
    const written = `Written in Gmail ${stamp()}`;
    await fake(h, 'gmail').write(address, { to: ada.address, subject: written, text: written });
    await arrives(h, ada.id, 'Sam', written);
    for (const who of ['Kim', ADMIN]) vitestExpect(await count(h, ada.id, who, written), `${who} sees Sam's own sent mail`).toBe(0);
    await fake(h, 'gmail').revoke(address);
    await poll(async () => ((await mailboxNow(h, 'Sam', box.id))?.status === 'needs-reconnect' ? true : null), 'the mailbox needs reconnecting', 60_000);
    for (const who of ['Kim', ADMIN]) vitestExpect(await count(h, ada.id, who, written), `${who} sees it once the mailbox needs reconnecting`).toBe(0);
  });

  it('conversations.mailbox-mail.delete is not found outside a disconnect, for anyone on any surface, and deletes nothing', async () => {
    const box = await samBox(h);
    const ada = await adaAt(h);
    const s = `Keep me ${stamp()}`;
    await fake(h, 'gmail').deliver(SAM_MAILBOX, { from: ada.address, subject: s, text: s });
    const message = await arrives(h, ada.id, 'Sam', s);
    const input = { mailboxId: box.id, messageIds: [message.id] };
    const callers = [
      ['Sam', 'Acme'],
      ['Kim', 'Acme'],
      [ADMIN, 'Acme'],
      [OWNER, 'Acme'],
      [BIRCH_ADMIN, 'Birch'],
    ] as const;
    for (const [who, sub] of callers) {
      const session = h.as(who, { subAccount: sub });
      for (const d of session.drivers) {
        const out = await d.call('conversations.mailbox-mail.delete', input);
        must(code(out) === 'not_found', `${who} in ${sub} over ${d.surface}: ${said(out)}`);
      }
    }
    const assistant = await h.assistant('Sam', { subAccount: 'Acme' }).driver('mcp').call('conversations.mailbox-mail.delete', input);
    must(code(assistant) === 'not_found', `Sam's assistant: ${said(assistant)}`);
    const still = (await seen(h, ada.id, 'Sam')).find((m) => m.id === message.id);
    vitestExpect({ subject: still?.subject, body: still?.body }, 'the message is untouched').toEqual({ subject: s, body: s });
  });
});

describe('the service, end to end', () => {
  it('pushes repeated, redelivered and found out of order land each email once, shown in the order they came', async () => {
    const sam = await samBox(h);
    const kim = await kimBox(h);
    const ada = await adaAt(h);
    const base = `Burst ${stamp()}`;
    const texts: string[] = [];
    for (let i = 0; i < 6; i++) {
      const text = `${base} #${i}`;
      texts.push(text);
      await fake(h, 'gmail').deliver(SAM_MAILBOX, { from: ada.address, subject: text, text, at: h.clock.now() + i * 1000 }, i % 2 === 0 ? { push: false } : { times: 3 });
      await fake(h, 'outlook').deliver(KIM_MAILBOX, { from: ada.address, subject: text, text, at: h.clock.now() + i * 1000 }, i % 2 === 0 ? { push: false } : { times: 2 });
    }
    await fake(h, 'gmail').repeat(SAM_MAILBOX);
    await fake(h, 'outlook').repeat(KIM_MAILBOX);
    await fake(h, 'gmail').redeliver();
    await fake(h, 'outlook').redeliver();
    for (const [who, box] of [['Sam', sam], ['Kim', kim]] as const) {
      await poll(async () => ((await seen(h, ada.id, who)).filter((m) => (m.subject ?? '').startsWith(base)).length >= texts.length ? true : null), `all six for ${who}`, 90_000);
      await synced(h, who, box);
      const mine = (await seen(h, ada.id, who)).filter((m) => (m.subject ?? '').startsWith(base));
      vitestExpect(mine.map((m) => m.subject), `${who}: each once, in the order they came`).toEqual(texts);
    }
  });

  it('a Gmail mailbox connected in two Sub-accounts syncs into each, and disconnecting it in one keeps the other syncing', async () => {
    const address = `twin.${stamp()}@acme.example`;
    const gmail = fake(h, 'gmail');
    const boxes: Record<string, { id: string }> = {};
    for (const sub of ['Acme', 'Cedar']) {
      boxes[sub] = ok<{ id: string }>(await rest(h, OWNER, sub).call('mailboxes.connect', { provider: 'gmail', credentials: { code: gmail.consent(address), state: await signInState(rest(h, OWNER, sub), 'gmail') } }), `the Owner connects ${address} in ${sub}`);
    }
    const adaAddress = `ada.${stamp()}@example.com`;
    const adas = { Acme: await adaAt(h, adaAddress, 'Acme'), Cedar: await adaAt(h, adaAddress, 'Cedar') };
    const first = `To the twin ${stamp()}`;
    await gmail.deliver(address, { from: adaAddress, subject: first, text: first });
    for (const sub of ['Acme', 'Cedar'] as const) {
      await arrives(h, adas[sub].id, OWNER, first, 60_000, sub);
      await synced(h, OWNER, boxes[sub] ?? { id: '' }, sub);
      vitestExpect(await count(h, adas[sub].id, OWNER, first, sub), `once in ${sub}`).toBe(1);
    }
    ok(await rest(h, OWNER, 'Cedar').call('mailboxes.disconnect', { id: boxes['Cedar']?.id }), 'the Owner disconnects it in Cedar');
    must(gmail.watching(address), 'Gmail still pushes the mailbox for Acme');
    must(gmail.grants(address) >= 1, 'and Google still honours our sign-in for it');
    const second = `After Cedar let go ${stamp()}`;
    await gmail.deliver(address, { from: adaAddress, subject: second, text: second });
    await arrives(h, adas.Acme.id, OWNER, second, 60_000, 'Acme');
    vitestExpect(await count(h, adas.Cedar.id, OWNER, second, 'Cedar'), 'nothing more lands in Cedar').toBe(0);
  });

  it('an Outlook mailbox connected in two Sub-accounts syncs into each, and disconnecting it in one keeps the other syncing', async () => {
    const address = `twin.o.${stamp()}@acme.example`;
    const outlook = fake(h, 'outlook');
    const boxes: Record<string, { id: string }> = {};
    for (const sub of ['Acme', 'Cedar']) {
      boxes[sub] = ok<{ id: string }>(await rest(h, OWNER, sub).call('mailboxes.connect', { provider: 'outlook', credentials: { code: outlook.consent(address), state: await signInState(rest(h, OWNER, sub), 'outlook') } }), `the Owner connects ${address} in ${sub}`);
    }
    const adaAddress = `ada.${stamp()}@example.com`;
    const adas = { Acme: await adaAt(h, adaAddress, 'Acme'), Cedar: await adaAt(h, adaAddress, 'Cedar') };
    const first = `To the Outlook twin ${stamp()}`;
    await outlook.deliver(address, { from: adaAddress, subject: first, text: first });
    for (const sub of ['Acme', 'Cedar'] as const) {
      await arrives(h, adas[sub].id, OWNER, first, 60_000, sub);
      vitestExpect(await count(h, adas[sub].id, OWNER, first, sub), `once in ${sub}`).toBe(1);
    }
    ok(await rest(h, OWNER, 'Cedar').call('mailboxes.disconnect', { id: boxes['Cedar']?.id }), 'the Owner disconnects it in Cedar');
    must(outlook.watching(address), 'Graph still notifies us of the mailbox for Acme');
    const second = `After Cedar let go of Outlook ${stamp()}`;
    await outlook.deliver(address, { from: adaAddress, subject: second, text: second });
    await arrives(h, adas.Acme.id, OWNER, second, 60_000, 'Acme');
    vitestExpect(await count(h, adas.Cedar.id, OWNER, second, 'Cedar'), 'nothing more lands in Cedar').toBe(0);
  });

  it('access withdrawn as the backfill starts: once Kim signs in again every email of the window lands once', async () => {
    const address = `kim.withdrawn.${stamp()}@acme.example`;
    const ada = await adaAt(h);
    const base = `Backfill ${stamp()}`;
    const total = 130;
    for (let i = 0; i < total; i++) {
      await fake(h, 'gmail').deliver(address, { from: ada.address, subject: `${base} #${i}`, text: `Email ${i}`, at: h.clock.now() - (i % 25) * DAY - (i + 1) * 60_000 }, { push: false });
    }
    const box = await connected(h, 'Kim', 'gmail', address);
    await fake(h, 'gmail').revoke(address);
    await poll(async () => ((await mailboxNow(h, 'Kim', box.id))?.status === 'needs-reconnect' ? true : null), 'the mailbox needs reconnecting', 60_000);
    const late = `${base} while withdrawn`;
    await fake(h, 'gmail').deliver(address, { from: ada.address, subject: late, text: late });
    await connected(h, 'Kim', 'gmail', address);
    await poll(async () => ((await seen(h, ada.id, 'Kim')).filter((m) => (m.subject ?? '').startsWith(base)).length >= total + 1 ? true : null), 'every email of the window', 120_000);
    await synced(h, 'Kim', box);
    const subjects = (await seen(h, ada.id, 'Kim')).map((m) => m.subject ?? '').filter((x) => x.startsWith(base));
    vitestExpect({ entries: subjects.length, distinct: new Set(subjects).size }).toEqual({ entries: total + 1, distinct: total + 1 });
  });

  it('regression: one email that conversations.inbound.add refuses (no sender address, or a NUL in it) stops its mailbox syncing for good: every later email waits behind it', async () => {
    const cases = [
      { provider: 'gmail', mail: { from: '', text: 'A message whose From names nobody' } },
      { provider: 'outlook', mail: { from: '', text: 'A message whose From names nobody' } },
      { provider: 'gmail', mail: { from: null, text: 'Before\u0000after' } },
    ] as const;
    for (const { provider, mail } of cases) {
      const address = `sam.odd.${provider}.${stamp()}@acme.example`;
      const box = await connected(h, 'Sam', provider, address);
      const ada = await adaAt(h);
      await fake(h, provider).deliver(address, { from: mail.from ?? ada.address, subject: `The odd one ${stamp()}`, text: mail.text });
      const after = `After the odd one, through ${provider} ${stamp()}`;
      await fake(h, provider).deliver(address, { from: ada.address, subject: after, text: after });
      await arrives(h, ada.id, 'Sam', after, 60_000);
      await synced(h, 'Sam', box);
    }
  });

  it('a huge email lands whole, and the mail after it lands too', async () => {
    const address = `sam.huge.${stamp()}@acme.example`;
    await connected(h, 'Sam', 'gmail', address);
    const ada = await adaAt(h);
    const big = `Huge ${stamp()}`;
    const text = `${big} ${'All the figures, line after line. '.repeat(90_000)}`;
    await fake(h, 'gmail').deliver(address, { from: ada.address, subject: big, text });
    const after = `After the huge one ${stamp()}`;
    await fake(h, 'gmail').deliver(address, { from: ada.address, subject: after, text: after });
    await arrives(h, ada.id, 'Sam', after, 90_000);
    const landed = await arrives(h, ada.id, 'Sam', big, 10_000);
    vitestExpect(landed.body.length, 'the body lands whole').toBe(text.length);
  });

  it("markup in an email's HTML never reaches an answer: the body is its text part, and the HTML's script and handlers show nowhere", async () => {
    await samBox(h);
    const ada = await adaAt(h);
    const s = `Markup ${stamp()}`;
    const html = `<p>Hello <b>Sam</b></p><script>alert(document.cookie)</script><img src="x" onerror="alert(1)"><a href="javascript:alert(2)">quote</a>`;
    await fake(h, 'gmail').deliver(SAM_MAILBOX, { from: ada.address, subject: s, text: 'Hello Sam <script>alert(3)</script>', html });
    const m = await arrives(h, ada.id, 'Sam', s);
    vitestExpect(m.body, 'the body is the text part, which the web app shows as text').toBe('Hello Sam <script>alert(3)</script>');
    const answer = JSON.stringify(m);
    for (const bad of ['document.cookie', 'onerror', 'javascript:']) must(!answer.includes(bad), `the answer carries the HTML's ${bad}: ${answer.slice(0, 800)}`);
  });

  it("Kim's reply in a conversation that Sam's shared mailbox brought never goes out through Sam's mailbox", async () => {
    const sam = await samBox(h);
    await kimBox(h);
    await defaultSender(h);
    const ada = await adaAt(h);
    ok(await rest(h, 'Sam').call('mailboxes.update', { id: sam.id, visibility: 'shared' }), 'Sam shares his mailbox');
    try {
      const s = `Shared thread ${stamp()}`;
      await fake(h, 'gmail').deliver(SAM_MAILBOX, { from: ada.address, subject: s, text: s });
      const m = await arrives(h, ada.id, 'Kim', s);
      const said_ = `Kim answers ${stamp()}`;
      const out = await rest(h, 'Kim').call('conversations.send', { conversationId: m.conversationId, channel: 'email', subject: `Re: ${s}`, body: said_ });
      if (out.ok) {
        const reply = out.data as { mailboxId?: string | null };
        must(reply.mailboxId !== sam.id, `Kim's reply goes through Sam's mailbox: ${said(out)}`);
      }
      await new Promise((resolve) => setTimeout(resolve, 3_000));
      must(!fake(h, 'gmail').sent(SAM_MAILBOX).some((x) => x.text.includes(said_)), "Kim's reply is in Sam's Gmail sent mail");
    } finally {
      ok(await rest(h, 'Sam').call('mailboxes.update', { id: sam.id, visibility: 'private' }), 'Sam makes it private again');
    }
  });

  it("Sam's reply goes out through the mailbox the conversation's email came through, of his two", async () => {
    await samBox(h);
    const address = `sam.second.${stamp()}@acme.example`;
    const second = await connected(h, 'Sam', 'outlook', address);
    const ada = await adaAt(h);
    const s = `Through Outlook ${stamp()}`;
    await fake(h, 'outlook').deliver(address, { from: ada.address, subject: s, text: s });
    const m = await arrives(h, ada.id, 'Sam', s);
    const answer = `Sam answers in Outlook ${stamp()}`;
    const reply = ok<{ mailboxId?: string | null }>(await rest(h, 'Sam').call('conversations.send', { conversationId: m.conversationId, channel: 'email', subject: `Re: ${s}`, body: answer }), 'Sam replies');
    vitestExpect(reply.mailboxId, 'through his Outlook mailbox').toBe(second.id);
    await poll(() => Promise.resolve(fake(h, 'outlook').sent(address).some((x) => x.text.includes(answer)) ? true : null), 'the reply in his Outlook sent items', 60_000);
    must(!fake(h, 'gmail').sent(SAM_MAILBOX).some((x) => x.text.includes(answer)), 'and never through his Gmail');
  });

  it("a one-to-one email Sam writes from the inbox, naming no sender, goes from the business's sender, never silently through his connected mailbox, which he can still pick", async () => {
    const sam = await samBox(h);
    const business = await defaultSender(h);
    const bob = ok<{ id: string }>(await rest(h, OWNER).call('contacts.create', { firstName: 'Bob', email: `bob.${stamp()}@example.com` }), 'adding Bob');
    const s = `First words ${stamp()}`;
    const out = await rest(h, 'Sam').call('conversations.send', { contactId: bob.id, channel: 'email', subject: s, body: s });
    const sent = ok<{ mailboxId?: string | null; from?: string | null }>(out, 'Sam writes to Bob');
    const mine = ok<{ mailboxes: { id: string; status: string }[] }>(await rest(h, 'Sam').call('mailboxes.list', {}), "Sam's mailboxes").mailboxes.filter((b) => b.status === 'connected').map((b) => b.id);
    must(mine.includes(sam.id), 'Sam has his Gmail connected');
    must((sent.mailboxId ?? null) === null && sent.from === business, `it goes from the business's sender ${business}, not his mailbox: ${said(out)}`);
    const picked = ok<{ mailboxId?: string | null; from?: string | null }>(await rest(h, 'Sam').call('conversations.send', { contactId: bob.id, channel: 'email', from: SAM_MAILBOX, subject: s, body: `${s} again` }), 'Sam picks his Gmail');
    must(picked.mailboxId === sam.id, `picked, it goes through his Gmail: ${JSON.stringify(picked)}`);
  });

  it('regression: the 30-day backfill counts from the first pull, not from connecting: a pull the provider holds back drops mail from the start of the window', async () => {
    let attempts = 0;
    for (;;) {
      attempts++;
      const address = `kim.window.${stamp()}@acme.example`;
      const ada = await adaAt(h);
      const inside = `Inside the window ${stamp()}`;
      const recent = `Well inside the window ${stamp()}`;
      const outside = `Outside the window ${stamp()}`;
      const gmail = fake(h, 'gmail');
      const t0 = h.clock.now();
      await gmail.deliver(address, { from: ada.address, subject: recent, text: recent, at: t0 - 20 * DAY }, { push: false });
      await gmail.deliver(address, { from: ada.address, subject: inside, text: inside, at: t0 - 30 * DAY + 30 * 60_000 }, { push: false });
      await gmail.deliver(address, { from: ada.address, subject: outside, text: outside, at: t0 - 31 * DAY }, { push: false });
      const box = await connected(h, 'Kim', 'gmail', address);
      const mark = gmail.requests.length;
      gmail.rateLimit(address, true, 3600);
      if ((await count(h, ada.id, 'Kim', recent)) > 0) {
        gmail.rateLimit(address, false);
        if (attempts < 3) continue;
        throw new Error('the backfill ran before the rate limit three times over; the check could not be made');
      }
      await poll(() => Promise.resolve(gmail.requests.slice(mark).some((r) => r.status === 429) ? true : null), 'the service meets the rate limit', 30_000);
      gmail.rateLimit(address, false);
      await h.clock.advance(2 * HOUR);
      await synced(h, 'Kim', box, 'Acme', 90_000);
      await arrives(h, ada.id, 'Kim', recent, 60_000);
      vitestExpect(await count(h, ada.id, 'Kim', outside), 'mail from before the window never comes in').toBe(0);
      vitestExpect(await count(h, ada.id, 'Kim', inside), 'mail from the 30 days before connecting comes in').toBe(1);
      return;
    }
  });
});

const INSIDE = [
  '10.0.0.5',
  '192.168.0.10',
  '172.16.5.4',
  '169.254.169.254',
  '100.64.0.1',
  '0.0.0.0',
  '[fd00::1]',
  '[fe80::1]',
  '[::]',
  '[::ffff:10.0.0.5]',
  '[::ffff:169.254.169.254]',
  '[64:ff9b::a9fe:a9fe]',
  'metadata.google.internal',
];

describe('IMAP server details', () => {
  it('an IMAP or SMTP host that points inside is refused at connect, before any connection, and nothing is kept', async () => {
    const address = `kim.inside.${stamp()}@acme.example`;
    const server = await h.fakes.imap.account(address);
    const count = async () => ok<{ mailboxes: unknown[] }>(await rest(h, 'Kim').call('mailboxes.list', {}), "Kim's mailboxes").mailboxes.length;
    const before = await count();
    for (const host of INSIDE) {
      for (const details of [{ ...server, host }, { ...server, smtpHost: host }]) {
        const started = Date.now();
        const out = await rest(h, 'Kim').call('mailboxes.connect', { provider: 'imap', credentials: details });
        must(code(out) === 'invalid_input', `connecting with ${details.host} and SMTP ${details.smtpHost}: ${said(out)}`);
        must(Date.now() - started < 10_000, `refused at once, without trying to connect to ${host} (${Date.now() - started} ms)`);
      }
    }
    vitestExpect(await count(), 'nothing is kept').toBe(before);
    vitestExpect(h.fakes.imap.logins(address).ok, 'the IMAP server never saw a sign-in for the SMTP ones').toBeLessThanOrEqual(INSIDE.length);
  });

  it('a mailbox whose host name now points inside is never connected to again: not at reconnect, not to send', async () => {
    const address = `kim.rebind.${stamp()}@acme.example`;
    const server = await h.fakes.imap.account(address);
    let answer = ['127.0.0.1'];
    const sync = createMailSync({
      system: h.pools.migrator,
      db: h.db,
      fetch: () => Promise.resolve(new Response(null, { status: 404 })),
      noticeKey: 'attack-mail-sync',
      notify: () => Promise.resolve(),
      now: () => h.clock.now(),
      imap: { tlsLoopback: { ca: await h.fakes.imap.ca() }, resolve: () => Promise.resolve(answer) },
    });
    const name = 'rebind.mail.test';
    const signed = await sync.signIn('imap', { ...server, host: name, smtpHost: name }, { accountId: harbor(), subAccountId: place('Acme').id, userId: h.world.user('Kim').id });
    must(signed.ok, `the sign-in through ${name}, which points at the fake: ${JSON.stringify(signed)}`);
    try {
      await sync.reconcile();
      await poll(() => Promise.resolve(h.fakes.imap.sessions(address).length > 0 ? true : null), 'the connection open', 30_000);
      const ok0 = h.fakes.imap.logins(address).ok;
      answer = ['10.0.0.7'];
      h.fakes.imap.drop(address);
      for (let i = 0; i < 4; i++) {
        await h.clock.advance(10_000);
        await sync.reconcile();
      }
      vitestExpect({ logins: h.fakes.imap.logins(address).ok - ok0, open: h.fakes.imap.sessions(address).length }, 'no connection to the old address after the name moved').toEqual({ logins: 0, open: 0 });
      const sent = await sync.send({ ref: randomUUID(), account: signed.credentialRef, to: 'ada@example.com', from: address, subject: 'Hi', body: 'Hi' }, { mayWrite: () => true, timeoutMs: 10_000 });
      vitestExpect({ status: sent.status, submitted: h.fakes.imap.submitted(address).length }, 'and nothing is sent through its SMTP server').toEqual({ status: 'refused', submitted: 0 });
    } finally {
      await sync.release(signed.credentialRef).catch(() => undefined);
      await sync.stop();
    }
  });

  it("regression: a mailbox whose host name now points inside stops syncing without asking its owner to sign in again: its sign-in stays live, retried in silence", async () => {
    const address = `kim.moved.${stamp()}@acme.example`;
    const server = await h.fakes.imap.account(address);
    let answer = ['127.0.0.1'];
    const sync = createMailSync({
      system: h.pools.migrator,
      db: h.db,
      fetch: () => Promise.resolve(new Response(null, { status: 404 })),
      noticeKey: 'attack-mail-sync',
      notify: () => Promise.resolve(),
      now: () => h.clock.now(),
      imap: { tlsLoopback: { ca: await h.fakes.imap.ca() }, resolve: () => Promise.resolve(answer) },
    });
    const name = 'moved.mail.test';
    const signed = await sync.signIn('imap', { ...server, host: name, smtpHost: name }, { accountId: harbor(), subAccountId: place('Acme').id, userId: h.world.user('Kim').id });
    must(signed.ok, `the sign-in: ${JSON.stringify(signed)}`);
    try {
      await sync.reconcile();
      await poll(() => Promise.resolve(h.fakes.imap.sessions(address).length > 0 ? true : null), 'the connection open', 30_000);
      answer = ['10.0.0.7'];
      h.fakes.imap.drop(address);
      for (let i = 0; i < 4; i++) {
        await h.clock.advance(10_000);
        await sync.reconcile();
      }
      const { rows } = await h.pools.migrator.query<{ status: string }>('SELECT status FROM mail_sync.sign_ins WHERE ref = $1', [signed.credentialRef]);
      vitestExpect(rows[0]?.status, 'the sign-in asks for its owner (revoked, so the mailbox shows as needing reconnecting)').toBe('revoked');
    } finally {
      await sync.release(signed.credentialRef).catch(() => undefined);
      await sync.stop();
    }
  });

  it('regression: signing in again to an IMAP mailbox that allows one connection is refused: our own open connection takes the only one', async () => {
    const address = `kim.single.${stamp()}@acme.example`;
    const server = await h.fakes.imap.account(address, { maxConnections: 1 });
    const box = ok<Mailbox>(await rest(h, 'Kim').call('mailboxes.connect', { provider: 'imap', credentials: server }), 'Kim connects it');
    await poll(() => Promise.resolve(h.fakes.imap.idling(address) ? true : null), 'our one connection waiting on the inbox', 30_000);
    const again = await rest(h, 'Kim').call('mailboxes.connect', { provider: 'imap', credentials: server });
    must(again.ok, `Kim signs in to it again: ${said(again)}`);
    vitestExpect((again.data as Mailbox).id, 'the same mailbox, connected').toBe(box.id);
  });
});

describe('IMAP over TLS', () => {
  const imapConnect = (credentials: object) => rest(h, 'Kim').call('mailboxes.connect', { provider: 'imap', credentials });
  const kimsMailboxes = async () => ok<{ mailboxes: Mailbox[] }>(await rest(h, 'Kim').call('mailboxes.list', {}), "Kim's mailboxes").mailboxes;

  it('STARTTLS end to end: every connection, the sync and a reply go over TLS, and no credential travels in clear', async () => {
    const address = `kim.tls.${stamp()}@acme.example`;
    const imap = h.fakes.imap;
    const server = await imap.account(address);
    const box = ok<Mailbox>(await imapConnect(server), 'Kim connects her IMAP mailbox over STARTTLS');
    const ada = await adaAt(h);
    const s = `Over TLS ${stamp()}`;
    await imap.deliver(address, { from: ada.address, subject: s, text: s });
    const m = await arrives(h, ada.id, 'Kim', s);
    await poll(() => Promise.resolve(imap.idling(address) ? true : null), 'the connection waiting on the inbox', 30_000);
    const said_ = `Answered over TLS ${stamp()}`;
    ok(await rest(h, 'Kim').call('conversations.send', { conversationId: m.conversationId, channel: 'email', subject: `Re: ${s}`, body: said_ }), 'Kim replies');
    const out = await poll(() => Promise.resolve(imap.submitted(address).find((x) => x.text.includes(said_)) ?? null), 'the reply at her SMTP server', 60_000);
    vitestExpect(out.secure, 'the reply went over TLS').toBe(true);
    const open = imap.sessions(address);
    must(open.length > 0 && open.every((x) => x.secure), `every connection of ours is over TLS: ${JSON.stringify(open)}`);
    vitestExpect({ imap: imap.logins(address).clear, smtp: imap.logins(address).smtpClear }, 'no credential in clear').toEqual({ imap: 0, smtp: 0 });
    vitestExpect(box.status).toBe('connected');
  });

  for (const [tls, what] of [
    ['none', 'offers no STARTTLS'],
    ['refuse', 'offers STARTTLS, then refuses it'],
  ] as const) {
    it(`a server that ${what} is refused at connect, with no credential sent in clear and nothing kept`, async () => {
      const address = `kim.plain.${tls}.${stamp()}@acme.example`;
      const imap = h.fakes.imap;
      const server = await imap.account(address, { tls });
      const before = (await kimsMailboxes()).length;
      const out = await imapConnect(server);
      must(code(out) === 'invalid_input' && /tls|secure/i.test(said(out)), `connecting: ${said(out)}`);
      vitestExpect({ imap: imap.logins(address).clear, smtp: imap.logins(address).smtpClear, in: imap.logins(address).ok }, 'no credential in clear, and no sign-in at all').toEqual({ imap: 0, smtp: 0, in: 0 });
      vitestExpect((await kimsMailboxes()).length, 'nothing kept').toBe(before);
    });
  }

  for (const [certificate, what] of [
    ['other-name', 'a certificate for another host name'],
    ['untrusted', 'a certificate signed by a CA nobody trusts'],
  ] as const) {
    it(`a server that presents ${what} is refused at connect, with no credential sent`, async () => {
      const address = `kim.cert.${certificate}.${stamp()}@acme.example`;
      const imap = h.fakes.imap;
      const server = await imap.account(address, { certificate });
      const before = (await kimsMailboxes()).length;
      const out = await imapConnect(server);
      must(code(out) === 'invalid_input', `connecting: ${said(out)}`);
      vitestExpect({ in: imap.logins(address).ok, clear: imap.logins(address).clear, failed: imap.logins(address).failed }, 'no credential reached the server').toEqual({ in: 0, clear: 0, failed: 0 });
      vitestExpect((await kimsMailboxes()).length, 'nothing kept').toBe(before);
    });
  }

  it('a connected mailbox whose server stops offering STARTTLS stops: it needs reconnecting, says why in Needs attention, and sends nothing in clear', async () => {
    const address = `kim.stripped.${stamp()}@acme.example`;
    const imap = h.fakes.imap;
    const server = await imap.account(address);
    const box = ok<Mailbox>(await imapConnect(server), 'Kim connects it over STARTTLS');
    await poll(() => Promise.resolve(imap.idling(address) ? true : null), 'the connection waiting on the inbox', 30_000);
    await imap.account(address, { tls: 'none' });
    imap.drop(address);
    const now = await poll(async () => {
      const found = (await kimsMailboxes()).find((x) => x.id === box.id);
      return found?.status === 'needs-reconnect' ? found : null;
    }, 'the mailbox needing reconnecting', 60_000);
    const reason = (now as Mailbox & { statusReason?: string | null }).statusReason ?? '';
    must(/tls|secure/i.test(reason), `it says why: ${reason}`);
    const attention = JSON.stringify(ok(await rest(h, 'Kim').call('needs-attention.list', {}), "Kim's Needs attention"));
    must(attention.includes(address) && /tls|secure/i.test(attention), `Needs attention names the mailbox and why: ${attention.slice(0, 800)}`);
    const { rows } = await h.pools.migrator.query<{ status: string; status_reason: string | null }>('SELECT s.status, s.status_reason FROM mail_sync.sign_ins s JOIN email_mailboxes mb ON mb.credential_ref = s.ref WHERE mb.id = $1', [box.id]);
    vitestExpect(rows[0]?.status, 'the sign-in waits for its owner').toBe('revoked');
    must(!(rows[0]?.status_reason ?? '').includes(server.password) && !reason.includes(server.password) && !attention.includes(server.password), 'no reason holds the password');
    vitestExpect({ imap: imap.logins(address).clear, smtp: imap.logins(address).smtpClear }, 'no credential in clear').toEqual({ imap: 0, smtp: 0 });
  });

  it("a reply through a server whose SMTP STARTTLS is stripped mid-session is not sent, and nothing goes in clear", async () => {
    const address = `kim.smtp.${stamp()}@acme.example`;
    const imap = h.fakes.imap;
    const server = await imap.account(address);
    ok<Mailbox>(await imapConnect(server), 'Kim connects it over STARTTLS');
    const ada = await adaAt(h);
    const s = `Before the strip ${stamp()}`;
    await imap.deliver(address, { from: ada.address, subject: s, text: s });
    const m = await arrives(h, ada.id, 'Kim', s);
    await imap.account(address, { tls: 'none' });
    const said_ = `Must not go in clear ${stamp()}`;
    const out = await rest(h, 'Kim').call('conversations.send', { conversationId: m.conversationId, channel: 'email', subject: `Re: ${s}`, body: said_ });
    await new Promise((resolve) => setTimeout(resolve, 5_000));
    vitestExpect({ submitted: imap.submitted(address).filter((x) => x.text.includes(said_)).length, smtpClear: imap.logins(address).smtpClear }, `nothing submitted and no credential in clear (${said(out)})`).toEqual({ submitted: 0, smtpClear: 0 });
  });
});

describe('IMAP over direct TLS (the harness names the fake\'s direct ports, as 993 and 465 are)', () => {
  const imapConnect = (credentials: object) => rest(h, 'Kim').call('mailboxes.connect', { provider: 'imap', credentials });
  const kimsMailboxes = async () => ok<{ mailboxes: Mailbox[] }>(await rest(h, 'Kim').call('mailboxes.list', {}), "Kim's mailboxes").mailboxes;

  it('IMAP and SMTP speak TLS from the first byte: the sign-in, the sync and a reply work, and no credential travels in clear', async () => {
    const address = `kim.direct.${stamp()}@acme.example`;
    const imap = h.fakes.imap;
    const server = await imap.account(address, { direct: 'tls' });
    must((await imap.directPorts()).includes(server.port) && (await imap.directPorts()).includes(server.smtpPort), `both servers are on direct-TLS ports: ${server.port}, ${server.smtpPort}`);
    ok<Mailbox>(await imapConnect(server), 'Kim connects it');
    const ada = await adaAt(h);
    const s = `Over direct TLS ${stamp()}`;
    await imap.deliver(address, { from: ada.address, subject: s, text: s });
    const m = await arrives(h, ada.id, 'Kim', s);
    const said_ = `Answered over direct TLS ${stamp()}`;
    ok(await rest(h, 'Kim').call('conversations.send', { conversationId: m.conversationId, channel: 'email', subject: `Re: ${s}`, body: said_ }), 'Kim replies');
    const out = await poll(() => Promise.resolve(imap.submitted(address).find((x) => x.text.includes(said_)) ?? null), 'the reply at her SMTP server', 60_000);
    vitestExpect(out.secure, 'the reply went over TLS').toBe(true);
    const open = imap.sessions(address);
    must(open.length > 0 && open.every((x) => x.secure), `every connection of ours is over TLS: ${JSON.stringify(open)}`);
    vitestExpect({ imap: imap.logins(address).clear, smtp: imap.logins(address).smtpClear }, 'no credential in clear').toEqual({ imap: 0, smtp: 0 });
  });

  for (const [options, what] of [
    [{ direct: 'plaintext' }, 'a plaintext IMAP server on a direct-TLS port'],
    [{ direct: 'plaintext-smtp' }, 'a plaintext SMTP server on a direct-TLS port'],
    [{ direct: 'tls', certificate: 'other-name' }, 'an IMAP certificate for another host name'],
    [{ direct: 'tls', certificate: 'untrusted' }, 'an IMAP certificate from a CA nobody trusts'],
    [{ direct: 'tls', smtpCertificate: 'other-name' }, 'an SMTP certificate for another host name'],
    [{ direct: 'tls', smtpCertificate: 'untrusted' }, 'an SMTP certificate from a CA nobody trusts'],
  ] as const) {
    it(`${what} is refused at connect, with no credential sent in clear and nothing kept`, async () => {
      const address = `kim.direct.bad.${stamp()}@acme.example`;
      const imap = h.fakes.imap;
      const server = await imap.account(address, options);
      const before = (await kimsMailboxes()).length;
      const out = await imapConnect(server);
      must(code(out) === 'invalid_input', `connecting: ${said(out)}`);
      vitestExpect({ imap: imap.logins(address).clear, smtp: imap.logins(address).smtpClear, submitted: imap.submitted(address).length }, 'no credential in clear, nothing submitted').toEqual({ imap: 0, smtp: 0, submitted: 0 });
      if (!('smtpCertificate' in options) && options.direct !== 'plaintext-smtp') vitestExpect(imap.logins(address).ok, 'no sign-in reached the IMAP server').toBe(0);
      vitestExpect((await kimsMailboxes()).length, 'nothing kept').toBe(before);
    });
  }
});

describe('conversation sight', () => {
  it("regression: Sam's private mail in a conversation the Admin sees moves its unread count and activity for the Admin, though they see none of it", async () => {
    await samBox(h);
    await defaultSender(h);
    const ada = await adaAt(h);
    const first = `Admin writes first ${stamp()}`;
    ok(await rest(h, ADMIN).call('conversations.send', { contactId: ada.id, channel: 'email', subject: first, body: first }), 'the Admin emails Ada');
    const view = async () => (await conversations(h, ada.id, ADMIN)).map(({ id, unreadCount, lastActivityAt, lastMessage, status }) => ({ id, unreadCount, lastActivityAt, lastMessage: (lastMessage as { id?: string } | null)?.id ?? null, status }));
    const before = await view();
    vitestExpect(before.length, 'the Admin sees the email conversation').toBe(1);
    const s = `Private to Sam, same conversation ${stamp()}`;
    await fake(h, 'gmail').deliver(SAM_MAILBOX, { from: ada.address, subject: s, text: s });
    const mine = await arrives(h, ada.id, 'Sam', s);
    vitestExpect(mine.conversationId, "it joins Ada's email conversation").toBe(before[0]?.id);
    const after = await view();
    must(JSON.stringify(after) === JSON.stringify(before), `the Admin sees the conversation as it was, with no unread count, activity or newest entry of the private mail: before ${JSON.stringify(before)}, after ${JSON.stringify(after)}`);
  });
});

describe('each viewer sees their own unread, activity and newest entry', () => {
  it('regression: mail the sync takes late, after Sam opened the conversation, never counts as unread for him: it is dated before the read', async () => {
    await samBox(h);
    const ada = await adaAt(h);
    const first = `First, read ${stamp()}`;
    await fake(h, 'gmail').deliver(SAM_MAILBOX, { from: ada.address, subject: first, text: first });
    const m = await arrives(h, ada.id, 'Sam', first);
    fake(h, 'gmail').rateLimit(SAM_MAILBOX, true, 60);
    const late = `Late ${stamp()}`;
    try {
      await fake(h, 'gmail').deliver(SAM_MAILBOX, { from: ada.address, subject: late, text: late });
      await h.clock.advance(30_000);
      ok(await rest(h, 'Sam').call('conversations.get', { id: m.conversationId }), 'Sam opens the conversation');
    } finally {
      fake(h, 'gmail').rateLimit(SAM_MAILBOX, false);
    }
    await h.clock.advance(120_000);
    await arrives(h, ada.id, 'Sam', late, 60_000);
    const listed = (await conversations(h, ada.id, 'Sam')).find((c) => c['id'] === m.conversationId);
    vitestExpect(listed?.['unreadCount'], `the late email is unread for Sam: ${JSON.stringify(listed)}`).toBe(1);
  });

  it("regression: Sam's list does not bring a conversation his mailbox just took mail into to the top: it orders by the activity everyone shares", async () => {
    await samBox(h);
    await defaultSender(h);
    const one = await adaAt(h);
    const two = await adaAt(h);
    for (const ada of [one, two]) {
      ok(await rest(h, ADMIN).call('conversations.send', { contactId: ada.id, channel: 'email', subject: `From the Admin ${stamp()}`, body: 'Hello' }), 'the Admin writes');
      await h.clock.advance(1_000);
    }
    const s = `Newest, to Sam ${stamp()}`;
    await fake(h, 'gmail').deliver(SAM_MAILBOX, { from: one.address, subject: s, text: s });
    await arrives(h, one.id, 'Sam', s);
    const list = ok<{ conversations: { id: string; contactId: string; lastActivityAt: string }[] }>(await rest(h, 'Sam').call('conversations.list', { limit: 50 }), "Sam's list").conversations;
    const at = (contactId: string) => list.findIndex((c) => c.contactId === contactId);
    must(at(one.id) >= 0 && at(two.id) >= 0, 'both conversations are in the first page');
    must(at(one.id) < at(two.id), `the conversation with the newest email comes first (at ${at(one.id)} and ${at(two.id)}): ${JSON.stringify(list.filter((c) => [one.id, two.id].includes(c.contactId)))}`);
  });

  it('read_at and its synced-mail index: no tenant reads or writes another place\'s, and the index covers synced mail alone', async () => {
    const { rows: index } = await h.pools.migrator.query<{ def: string }>("SELECT indexdef AS def FROM pg_indexes WHERE indexname = 'messages_synced_by_conversation'");
    must(/mailbox_id IS NOT NULL/.test(index[0]?.def ?? '') && /author_kind IS NULL/.test(index[0]?.def ?? ''), `the index: ${index[0]?.def ?? 'missing'}`);
    const { rows } = await h.pools.migrator.query<{ id: string }>('SELECT id::text FROM conversations WHERE sub_account_id = $1 LIMIT 1', [place('Acme').id]);
    const id = rows[0]?.id;
    must(id, 'an Acme conversation');
    const birch = tenant(harbor(), place('Birch').id, user(BIRCH_ADMIN));
    const seenRows = await h.db.withTenantClient(birch, async (c) => (await c.query('SELECT read_at FROM conversations WHERE id = $1', [id])).rowCount);
    vitestExpect(seenRows, "Birch reads none of Acme's").toBe(0);
    const changed = await h.db.withTenantClient(birch, async (c) => (await c.query("UPDATE conversations SET read_at = now() + interval '1 day' WHERE id = $1", [id])).rowCount);
    vitestExpect(changed, "nor changes Acme's").toBe(0);
  });
});

describe('private-mail activity moves only its owner\'s list', () => {
  it("Sam's private mail moves nobody else's list: Kim and the Admin keep their order, activity and Contact as they were", async () => {
    await samBox(h);
    await defaultSender(h);
    const one = await adaAt(h);
    const two = await adaAt(h);
    for (const ada of [one, two]) {
      ok(await rest(h, ADMIN).call('conversations.send', { contactId: ada.id, channel: 'email', subject: `From the Admin ${stamp()}`, body: 'Hello' }), 'the Admin writes');
      await h.clock.advance(1_000);
    }
    type Listed = { id: string; contactId: string; lastActivityAt: string; unreadCount: number };
    const view = async (who: string) => {
      const list = ok<{ conversations: Listed[]; unreadTotal?: number }>(await rest(h, who).call('conversations.list', { limit: 100 }), `${who}'s list`);
      const mine = list.conversations.filter((c) => c.contactId === one.id || c.contactId === two.id);
      const contact = ok(await rest(h, who).call('contacts.get', { id: one.id }), `${who} reads Ada`);
      return { order: mine.map((c) => c.contactId), conversations: mine, unreadTotal: list.unreadTotal ?? null, contact };
    };
    const before = { kim: await view('Kim'), admin: await view(ADMIN) };
    vitestExpect(before.kim.order, 'Kim sees the newer conversation first').toEqual([two.id, one.id]);
    const s = `Private, moves Sam's list alone ${stamp()}`;
    await fake(h, 'gmail').deliver(SAM_MAILBOX, { from: one.address, subject: s, text: s });
    await arrives(h, one.id, 'Sam', s);
    const sams = ok<{ conversations: Listed[] }>(await rest(h, 'Sam').call('conversations.list', { limit: 100 }), "Sam's list").conversations.filter((c) => c.contactId === one.id || c.contactId === two.id);
    vitestExpect(sams.map((c) => c.contactId), "Sam's list moves the conversation his mailbox took mail into to the top").toEqual([one.id, two.id]);
    const after = { kim: await view('Kim'), admin: await view(ADMIN) };
    must(JSON.stringify(after) === JSON.stringify(before), `Kim's and the Admin's lists and Contact are as they were: before ${JSON.stringify(before)}, after ${JSON.stringify(after)}`);
  });

  it("Sam's pages, one conversation at a time, follow the same merged order as one page, each conversation once", async () => {
    await samBox(h);
    const whole = ok<{ conversations: { id: string }[] }>(await rest(h, 'Sam').call('conversations.list', { limit: 8 }), "Sam's first eight").conversations.map((c) => c.id);
    const paged: string[] = [];
    let cursor: string | null | undefined;
    while (paged.length < whole.length) {
      const page = ok<{ conversations: { id: string }[]; cursor: string | null }>(await rest(h, 'Sam').call('conversations.list', { limit: 1, ...(cursor ? { cursor } : {}) }), 'a page of one');
      paged.push(...page.conversations.map((c) => c.id));
      cursor = page.cursor;
      if (!cursor) break;
    }
    vitestExpect(paged, 'the same conversations in the same order').toEqual(whole);
  });

  it("regression: one User's own transaction reads which conversations another User's private mailbox took mail into, and when, and writes rows that move their list", async () => {
    await samBox(h);
    const ada = await adaAt(h);
    const s = `Private activity ${stamp()}`;
    await fake(h, 'gmail').deliver(SAM_MAILBOX, { from: ada.address, subject: s, text: s });
    const m = await arrives(h, ada.id, 'Sam', s);
    const sam = h.world.user('Sam').id;
    const { rows } = await h.pools.migrator.query<{ n: number }>('SELECT count(*)::int AS n FROM conversation_private_activity WHERE conversation_id = $1 AND user_id = $2', [m.conversationId, sam]);
    vitestExpect(rows[0]?.n, "Sam's private activity is kept").toBe(1);
    const kim = tenant(harbor(), place('Acme').id, user('Kim'));
    const read = await h.db.withTenantClient(kim, async (c) => (await c.query('SELECT conversation_id, at FROM conversation_private_activity WHERE user_id = $1', [sam])).rowCount);
    const wrote = await attempt(
      kim,
      `INSERT INTO conversation_private_activity (sub_account_id, account_id, conversation_id, user_id, at) VALUES ($1, $2, $3, $4, now() + interval '1 day')
       ON CONFLICT (sub_account_id, account_id, conversation_id, user_id) DO UPDATE SET at = EXCLUDED.at`,
      [place('Acme').id, harbor(), m.conversationId, sam],
    );
    vitestExpect({ read, wrote: wrote === 'ran' ? 'ran' : 'refused' }, "Kim's transaction neither reads Sam's private activity nor writes it").toEqual({ read: 0, wrote: 'refused' });
  });
});

describe("a mailbox's provider connection", () => {
  it("is changed by its owner alone: another User who may send neither rotates nor revokes Sam's, and an Admin may not rotate it", async () => {
    const box = await samBox(h);
    const signIn = await signInOf(h, box.id);
    const { rows } = await h.pools.migrator.query<{ id: string }>('SELECT id::text FROM tenancy.provider_connections WHERE ref = $1 AND revoked_at IS NULL', [signIn.ref]);
    const connection = rows[0]?.id ?? '';
    must(connection !== '', "Sam's mailbox has its connection");
    const kim = tenant(harbor(), place('Acme').id, user('Kim'));
    const admin = tenant(harbor(), place('Acme').id, user(ADMIN));
    const met = {
      kimRotates: await attempt(kim, 'SELECT public.email_mailbox_connection_change($1::uuid, $2::uuid)', [connection, randomUUID()]),
      kimRevokes: await attempt(kim, 'SELECT public.email_mailbox_connection_change($1::uuid, NULL)', [connection]),
      adminRotates: await attempt(admin, 'SELECT public.email_mailbox_connection_change($1::uuid, $2::uuid)', [connection, randomUUID()]),
    };
    for (const [who, result] of Object.entries(met)) must(/owner/i.test(result), `${who}: ${result}`);
    const { rows: still } = await h.pools.migrator.query('SELECT 1 FROM tenancy.provider_connections WHERE id = $1 AND revoked_at IS NULL', [connection]);
    vitestExpect(still.length, 'the connection is still live').toBe(1);
  });
});

describe('the cleanups', () => {
  it('mail_sync.cleanups holds no tenant column, and its functions run for no tenant: not callable by the app role, none a definer', async () => {
    const { rows: cols } = await h.pools.migrator.query<{ c: string }>("SELECT column_name AS c FROM information_schema.columns WHERE table_schema = 'mail_sync' AND table_name = 'cleanups' AND column_name IN ('account_id', 'sub_account_id')");
    vitestExpect(cols, 'no column a move or a purge would take it by').toEqual([]);
    const { rows: fns } = await h.pools.migrator.query<{ name: string; definer: boolean; app: boolean }>(
      `SELECT p.proname AS name, p.prosecdef AS definer, has_function_privilege('mados_app', p.oid, 'EXECUTE') AS app
       FROM pg_proc p JOIN pg_namespace n ON n.oid = p.pronamespace WHERE n.nspname = 'mail_sync' ORDER BY 1`,
    );
    must(fns.length >= 4, `the cleanup functions: ${JSON.stringify(fns)}`);
    for (const f of fns) must(!f.definer && !f.app, `mail_sync.${f.name}: ${JSON.stringify(f)}`);
    for (const ctx of [tenant(harbor(), place('Acme').id, user(ADMIN)), tenant(harbor(), null, user(OWNER))]) {
      for (const sql of ['SELECT mail_sync.record_cleanup(NULL::mail_sync.sign_ins)', "INSERT INTO mail_sync.cleanups (ref, provider, address) VALUES ('x', 'gmail', 'x')", 'UPDATE mail_sync.cleanups SET next_try_at = now() + interval \'10 years\'']) {
        const met = await attempt(ctx, sql);
        must(/permission denied/i.test(met), `${sql} as ${ctx.principal.id}: ${met}`);
      }
    }
  });

  it("a tenant cannot end another's sign-in through its own secrets: the refresh token behind a live sign-in cannot be deleted", async () => {
    const box = await samBox(h);
    const signIn = await signInOf(h, box.id);
    const tokenId = signIn.refresh_token_id;
    must(tokenId !== null, 'it keeps a refresh token');
    for (const who of [user('Sam'), user(ADMIN), { kind: 'system' as const, id: 'mail-sync' }]) {
      const met = await attempt(tenant(harbor(), place('Acme').id, who), 'DELETE FROM secrets.secrets WHERE id = $1', [tokenId]);
      must(met !== 'ran' || (await h.pools.migrator.query('SELECT 1 FROM secrets.secrets WHERE id = $1', [tokenId])).rowCount === 1, `${who.id} deletes the token behind the live sign-in: ${met}`);
    }
    const birch = await attempt(tenant(harbor(), place('Birch').id, user(BIRCH_ADMIN)), 'DELETE FROM secrets.secrets WHERE id = $1', [tokenId]);
    vitestExpect((await h.pools.migrator.query('SELECT 1 FROM secrets.secrets WHERE id = $1', [tokenId])).rowCount, `the token is still there (Birch: ${birch})`).toBe(1);
    vitestExpect((await signInOf(h, box.id)).status).toBe('live');
  });

  it('a disconnect leaves no copy of the token once the provider let go', async () => {
    const address = `sam.leaving.${stamp()}@acme.example`;
    const box = await connected(h, 'Sam', 'outlook', address);
    const signIn = await signInOf(h, box.id);
    ok(await rest(h, 'Sam').call('mailboxes.disconnect', { id: box.id }), 'Sam disconnects it');
    await poll(async () => {
      const { rows } = await h.pools.migrator.query<{ n: number }>('SELECT count(*)::int AS n FROM mail_sync.cleanups WHERE ref = $1', [signIn.ref]);
      return rows[0]?.n === 0 && !fake(h, 'outlook').watching(address) ? true : null;
    }, 'the cleanup done and its copy gone', 60_000);
  });
});

let agencyMove: { address: string; adaId: string; subject: string } | undefined;

describe('a handover', () => {
  it("regression: a Sub-account where an Agency user's mailbox synced mail cannot be handed over: the move drops the mailbox, which its synced mail still names", async () => {
    const address = `agency.${stamp()}@harbor.example`;
    const gmail = fake(h, 'gmail');
    ok(await rest(h, OWNER, 'Cedar').call('mailboxes.connect', { provider: 'gmail', credentials: { code: gmail.consent(address), state: await signInState(rest(h, OWNER, 'Cedar'), 'gmail') } }), "Harbor's Owner connects a Gmail mailbox in Cedar");
    const ada = await adaAt(h, undefined, 'Cedar');
    const s = `To the Agency's mailbox ${stamp()}`;
    await gmail.deliver(address, { from: ada.address, subject: s, text: s });
    await arrives(h, ada.id, OWNER, s, 60_000, 'Cedar');
    const juniper = h.world.account('Juniper').id;
    await h.pools.admin.query("UPDATE accounts SET kind = 'agency' WHERE id = $1", [juniper]);
    const offer = ok<{ id: string }>(await rest(h, OWNER, null).call('handovers.start', { subAccountId: place('Cedar').id, toAccountId: juniper }), 'Harbor offers Cedar');
    ok(await rest(h, 'Owner of Juniper', null).call('handovers.accept', { id: offer.id }), 'Juniper accepts Cedar');
    agencyMove = { address, adaId: ada.id, subject: s };
    const { rows } = await h.pools.migrator.query<{ n: number }>(
      "SELECT count(*)::int AS n FROM mail_sync.sign_ins s JOIN secrets.secrets t ON t.id = s.refresh_token_id WHERE s.address = $1 AND s.status = 'live' AND t.account_id = $2",
      [address, juniper],
    );
    vitestExpect(rows[0]?.n, "no live sign-in of the Owner's mailbox, with its token, moved to Juniper").toBe(0);
  });

  it("the staying Agency user's mailbox lets go at Google, leaves no copy of its token, and Juniper sees none of its mail", async () => {
    must(agencyMove, 'the handover of Cedar ran first');
    const { address, adaId, subject } = agencyMove;
    const gmail = fake(h, 'gmail');
    await vitestExpect.poll(async () => {
      const { rows } = await h.pools.migrator.query<{ n: number }>('SELECT count(*)::int AS n FROM mail_sync.cleanups WHERE address = $1', [address]);
      return { watching: gmail.watching(address), grants: gmail.grants(address), cleanupRows: rows[0]?.n };
    }, { timeout: 60_000 }).toEqual({ watching: false, grants: 0, cleanupRows: 0 });
    const juniper = 'Owner of Juniper';
    const seenThere = await seen(h, adaId, juniper, 'Cedar');
    must(!seenThere.some((m) => (m.subject ?? '').includes(subject)), `Juniper's Owner reads the Agency user's private mail in Cedar: ${JSON.stringify(seenThere).slice(0, 600)}`);
    const found = ok<{ count: number }>(await rest(h, juniper, 'Cedar').call('conversations.search', { q: subject }), "Juniper's Owner searches Cedar");
    vitestExpect(found.count, 'and finds none of it').toBe(0);
    const listed = await conversations(h, adaId, juniper, 'Cedar');
    must(listed.every((c) => c['unreadCount'] === 0), `nor a count of it: ${JSON.stringify(listed).slice(0, 600)}`);
  });

  it("a mailbox connected in Birch keeps syncing once Birch moves to Juniper, its sign-in and refresh token moved with it", async () => {
    const address = `birch.${stamp()}@birch.example`;
    const gmail = fake(h, 'gmail');
    const box = ok<{ id: string }>(await rest(h, BIRCH_ADMIN, 'Birch').call('mailboxes.connect', { provider: 'gmail', credentials: { code: gmail.consent(address), state: await signInState(rest(h, BIRCH_ADMIN, 'Birch'), 'gmail') } }), "Birch's Admin connects a Gmail mailbox");
    const ada = await adaAt(h, undefined, 'Birch');
    const before = `Before the move ${stamp()}`;
    await gmail.deliver(address, { from: ada.address, subject: before, text: before });
    await arrives(h, ada.id, BIRCH_ADMIN, before, 60_000, 'Birch');
    const juniper = h.world.account('Juniper').id;
    await h.pools.admin.query("UPDATE accounts SET kind = 'agency' WHERE id = $1", [juniper]);
    const offer = ok<{ id: string }>(await rest(h, OWNER, null).call('handovers.start', { subAccountId: place('Birch').id, toAccountId: juniper }), 'Harbor offers Birch');
    ok(await rest(h, 'Owner of Juniper', null).call('handovers.accept', { id: offer.id }), 'Juniper accepts Birch');
    const signIn = await signInOf(h, box.id);
    vitestExpect({ account: signIn.account_id, status: signIn.status }, 'the sign-in moved with Birch').toEqual({ account: juniper, status: 'live' });
    const tokenId = signIn.refresh_token_id;
    must(tokenId !== null, 'it keeps its refresh token');
    const token = await h.db.withTenantClient(tenant(juniper, place('Birch').id, { kind: 'system', id: 'mail-sync' }), (c) => secrets.get(c, tokenId, TOKEN_PURPOSE));
    must(typeof token === 'string' && token.length > 0, 'the token opens at its new place');
    const after = `After the move ${stamp()}`;
    await gmail.deliver(address, { from: ada.address, subject: after, text: after });
    await poll(async () => {
      const { rows } = await h.pools.migrator.query<{ n: number }>('SELECT count(*)::int AS n FROM messages WHERE sub_account_id = $1 AND subject = $2 AND deleted_at IS NULL', [place('Birch').id, after]);
      return (rows[0]?.n ?? 0) > 0 ? rows[0]?.n : null;
    }, "the email after the move in Ada's conversation", 60_000);
    const { rows } = await h.pools.migrator.query<{ status: string }>('SELECT status FROM email_mailboxes WHERE id = $1', [box.id]);
    vitestExpect(rows[0]?.status, 'the mailbox stays connected').toBe('connected');
  });
});

describe('a reply sent through a connected Gmail', () => {
  for (const rewrites of [true, false]) {
    it(`shows once in the conversation, with Gmail ${rewrites ? 'replacing' : 'keeping'} our Message-ID`, async () => {
      const gmail = h.fakes.gmail;
      gmail.rewritesMessageIds(rewrites);
      try {
        const address = `kim.sent.${stamp()}@gmail.example`;
        await connected(h, 'Kim', 'gmail', address);
        const ada = await adaAt(h);
        const asked = `Opening hours ${stamp()}`;
        await gmail.deliver(address, { from: ada.address, subject: asked, text: 'Are you open on Saturday?' });
        const m = await arrives(h, ada.id, 'Kim', asked);
        const reply = `Nine to one ${stamp()}`;
        ok(await rest(h, 'Kim').call('conversations.send', { conversationId: m.conversationId, channel: 'email', subject: `Re: ${asked}`, body: reply }), 'Kim replies');
        await poll(() => Promise.resolve(gmail.sent(address).some((x) => x.text.includes(reply)) ? true : null), 'the reply in Gmail sent mail', 60_000);
        await new Promise((resolve) => setTimeout(resolve, 8_000));
        vitestExpect(await count(h, ada.id, 'Kim', reply), 'the reply in its conversation').toBe(1);
      } finally {
        gmail.rewritesMessageIds(false);
      }
    }, 120_000);
  }
});

describe("a mailbox's connection undone and that undone again", () => {
  it("regression: mailboxes.connect undone and that undone again brings the mailbox back needing reconnecting, saying so in Needs attention, and signing in again connects it", async () => {
    const address = `sam.redo.${stamp()}@gmail.example`;
    const sam = rest(h, 'Sam');
    const first = await sam.call('mailboxes.connect', { provider: 'gmail', credentials: { code: fake(h, 'gmail').consent(address), state: await signInState(sam, 'gmail') } });
    const box = ok<Mailbox>(first, `connecting ${address}`);
    const undone = await sam.call('activity-log.undo', { entryId: first.ok ? first.operation?.entryId : undefined });
    const redone = await sam.call('activity-log.undo', { entryId: undone.ok ? undone.operation?.entryId : undefined });
    const now = await mailboxNow(h, 'Sam', box.id);
    const reason = (now as (Mailbox & { statusReason?: string | null }) | undefined)?.statusReason ?? '';
    const attention = JSON.stringify(ok(await sam.call('needs-attention.list', {}), "Sam's Needs attention"));
    const again = await connected(h, 'Sam', 'gmail', address);
    vitestExpect({
      undone: undone.ok,
      redone: redone.ok,
      status: now?.status ?? null,
      saysSignInAgain: /sign in again/i.test(reason),
      inNeedsAttention: attention.includes(address),
      signedInAgain: again.status,
    }).toEqual({ undone: true, redone: true, status: 'needs-reconnect', saysSignInAgain: true, inNeedsAttention: true, signedInAgain: 'connected' });
  });
});
