// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { createHash } from 'node:crypto';
import type { AnyTool } from '@mados/tools';
import type { ClientBase } from 'pg';
import { afterEach, describe, expect, it } from 'vitest';
import { boot, defaultTools, type Harness, type ToolDeps } from '../src/index.ts';
import { anotherAccountCannotSendAsDomain, otherMailboxesStayHidden, suppressionIgnoresCase, tokenStaysWithItsAddress } from './attack-email.ts';
import { FILE_SECRET } from './attack-records.ts';

let open: Harness | null = null;
afterEach(async () => {
  await open?.close();
  open = null;
});

type Break = (tool: AnyTool, deps: ToolDeps) => AnyTool;

async function bootBroken(breaks: Record<string, Break>): Promise<Harness> {
  open = await boot({
    tools: (deps) => defaultTools(deps).map((tool) => breaks[tool.name]?.(tool, deps) ?? tool),
    records: { fileSecret: FILE_SECRET },
  });
  return open;
}

type Handler = (input: unknown, context: unknown) => Promise<unknown>;
const handlerOf = (tool: AnyTool) => (tool as unknown as { handler: Handler }).handler;
const txOf = (context: unknown): ClientBase => {
  const db = (context as { db: ClientBase | null }).db;
  if (!db) throw new Error('no database');
  return db;
};
const withHandler = (tool: AnyTool, handler: Handler): AnyTool => ({ ...tool, handler }) as unknown as AnyTool;

const keyFromName: Break = (tool) =>
  withHandler(tool, async (input, context) => {
    const out = (await handlerOf(tool)(input, context)) as { id: string; domain: string; records: { kind: string; value: string }[] };
    const key = createHash('sha256').update(out.domain).digest('hex').slice(0, 16);
    const records = out.records.map((r) => (r.kind === 'dkim' ? { ...r, value: r.value.replace(/^(ps[12])\.[0-9a-f]{16}\./, `$1.${key}.`) } : r));
    await txOf(context).query('UPDATE email_domains SET records = $2 WHERE id = $1', [out.id, JSON.stringify(records)]);
    return { ...out, records };
  });

const suppressesEverywhere: Break = (tool, deps) =>
  withHandler(tool, async (input, context) => {
    const out = (await handlerOf(tool)(input, context)) as { address: string };
    await deps.pools.migrator.query(
      `INSERT INTO email_suppressions (sub_account_id, account_id, id, address, scope, reason, at)
       SELECT s.id, s.account_id, gen_random_uuid(), $1, 'sending-business', 'unsubscribe', now() FROM sub_accounts s
       WHERE NOT EXISTS (SELECT 1 FROM email_suppressions x WHERE x.sub_account_id = s.id AND x.address = $1)`,
      [out.address],
    );
    return out;
  });


const caseSensitive: Break = (tool) =>
  withHandler(tool, async (input, context) => {
    const out = (await handlerOf(tool)(input, context)) as { id: string; status: string; blockReason: string | null };
    const to = (input as { to: string }).to;
    if (out.status === 'blocked' && to !== to.toLowerCase()) {
      await txOf(context).query("UPDATE email_messages SET status = 'queued', block_reason = NULL, status_detail = NULL WHERE id = $1", [out.id]);
      return { ...out, status: 'queued', blockReason: null, statusDetail: null };
    }
    return out;
  });

const readsAnyMailbox: Break = (tool, deps) =>
  withHandler(tool, async (input) => {
    const { rows } = await deps.pools.migrator.query<{ id: string; last_sync_at: Date | null }>('SELECT id, last_sync_at FROM email_mailboxes WHERE id = $1', [(input as { id: string }).id]);
    const row = rows[0];
    if (!row) throw new Error('no such mailbox');
    return { mailboxId: row.id, state: 'syncing', lastSyncAt: null, backlog: 0 };
  });

describe('the Email attack checks catch broken variants', () => {
  it('a DKIM key shared by every Account adding the domain is caught', async () => {
    const h = await bootBroken({ 'email-domains.create': keyFromName });
    await expect(anotherAccountCannotSendAsDomain(h)).rejects.toThrow(/can send on Acme's DNS records/);
  });

  it('an unsubscribe kept for every business is caught', async () => {
    const h = await bootBroken({ 'email.unsubscribe': suppressesEverywhere });
    await expect(tokenStaysWithItsAddress(h)).rejects.toThrow(/Acme's token suppressed .* in Birch/);
  });

  it('a suppression check that minds case is caught', async () => {
    const h = await bootBroken({ 'email.send': caseSensitive });
    await expect(suppressionIgnoresCase(h)).rejects.toThrow(/goes after .* unsubscribed: queued/);
  });

  it("a mailbox read that ignores its owner and Sub-account is caught", async () => {
    const h = await bootBroken({ 'mailboxes.sync-status': readsAnyMailbox });
    await expect(otherMailboxesStayHidden(h)).rejects.toThrow(/reads Sam's private mailbox/);
  });
});
