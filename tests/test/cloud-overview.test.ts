// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { newId } from '@mados/shared';
import { afterAll, beforeAll, expect, it } from 'vitest';
import { boot, type Harness, type Outcome } from '../src/index.ts';

let h: Harness;
const OWNER = 'Owner of Harbor';
const marker = `private-${newId()}`;
const operator = newId();

beforeAll(async () => {
  h = await boot();
}, 600_000);

afterAll(async () => {
  await h?.close();
});

function ok<T>(answer: Outcome): T {
  if (!answer.ok) throw new Error(JSON.stringify(answer.error));
  return answer.data as T;
}

interface Detail {
  subAccounts: {
    id: string;
    setup: Record<string, boolean>;
    connections: Record<string, boolean | null>;
    activityCounts: { userActions: number };
    lastActivityAt: string | null;
    pausedAt: string | null;
  }[];
}

const read = async <T>(name: string, input: object): Promise<T> => {
  const answer = await h.staffOperator({ userId: operator }).driver('internal').call(name, input);
  expect(JSON.stringify(answer)).not.toContain(marker);
  return ok<T>(answer);
};

it('checks the same seven facts as onboarding, independent of skips, deleted objects and undone imports', async () => {
  const db = h.pools.migrator;
  const accountId = h.world.account('Harbor').id;
  const acme = h.world.subAccount('Acme').id;
  const place = [accountId, acme];
  const owner = h.as(OWNER, { subAccount: 'Acme' }).driver('rest');
  const kinds = ['phone-number', 'sending-domain', 'calendar', 'google', 'meta', 'contacts', 'workflow'];
  const fields = ['phoneNumber', 'sendingDomainVerified', 'calendar', 'googleConnected', 'metaConnected', 'contactsImported', 'workflowPublished'];
  ok(await h.as(OWNER).driver('rest').call('onboarding-checklists.update', {
    brandId: h.world.brand('Harbor Digital').id, steps: kinds.map((kind) => ({ title: kind, kind })),
  }));
  ok(await owner.call('get-started.update', { step: 'calendar', skipped: true }));
  const compare = async (done: boolean) => {
    const detail = await read<Detail>('cloud.accounts.get', { accountId });
    const sub = detail.subAccounts.find((s) => s.id === acme);
    const checklist = ok<{ steps: { done: boolean }[] }>(await owner.call('onboarding-checklists.get', {}));
    const started = ok<{ steps: { id: string; done: boolean; skipped: boolean }[] }>(await owner.call('get-started.get', {}));
    expect(started.steps.find((s) => s.id === 'calendar')).toMatchObject({ done, skipped: true });
    expect(checklist.steps.map((s) => s.done)).toEqual(fields.map(() => done));
    expect(sub?.setup).toEqual(Object.fromEntries(fields.map((key) => [key, done])));
    expect(detail.subAccounts.find((s) => s.id !== acme)?.setup['contactsImported']).toBe(false);
    return sub;
  };
  await compare(false);
  const entry = newId();
  await db.query(`INSERT INTO activity_log(account_id,sub_account_id,id,principal_kind,principal_id,action,action_class,reason)
    VALUES ($1,$2,$3,'user','owner','contacts.import','reversible',$4)`, [...place, entry, marker]);
  await db.query(`INSERT INTO contact_imports(account_id,sub_account_id,id,file_name,mode,status,rows,added,entry_id,created_by_kind,created_by_id)
    VALUES ($1,$2,gen_random_uuid(),$3,'add','finished',1,1,$4,'user','owner')`, [...place, marker, entry]);
  await db.query(`INSERT INTO phone.objects(account_id,sub_account_id,id,kind,data) VALUES
    ($1,$2,gen_random_uuid(),'number','{"status":"active","source":"bought"}'),($1,$2,gen_random_uuid(),'brand','{"status":"in-review"}'),
    ($1,$2,gen_random_uuid(),'campaign','{"status":"pending"}')`, place);
  await db.query(`INSERT INTO email_domains(account_id,sub_account_id,id,domain,reply_domain,records,status,status_reason)
    VALUES ($1,$2,gen_random_uuid(),'example.org','reply.example.org','[]','verified',$3)`, [...place, marker]);
  await db.query(`INSERT INTO calendar_objects(account_id,sub_account_id,id,kind,data) VALUES
    ($1,$2,gen_random_uuid(),'calendar','{}'),($1,$2,gen_random_uuid(),'calendar-connection','{"status":"connected","provider":"google"}')`, place);
  await db.query(`INSERT INTO channel_accounts(account_id,sub_account_id,id,channel,name,status,status_reason)
    VALUES ($1,$2,gen_random_uuid(),'instagram',$3,'healthy',$3)`, [...place, marker]);
  await db.query(`INSERT INTO workflows(account_id,sub_account_id,id,name,type,status,live_version,draft)
    VALUES ($1,$2,gen_random_uuid(),$3,'marketing','paused',1,'{}')`, [...place, marker]);
  expect(await compare(true)).toMatchObject({ pausedWorkflows: 1, pendingA2p: 2, connections: { googleCalendar: true, metaMessaging: true } });
  await db.query(`UPDATE calendar_objects SET deleted_at=now() WHERE account_id=$1 AND sub_account_id=$2 AND kind='calendar'`, place);
  await db.query(`UPDATE calendar_objects SET data=data||'{"status":"broken"}' WHERE account_id=$1 AND sub_account_id=$2 AND kind='calendar-connection'`, place);
  await db.query(`UPDATE channel_accounts SET status='revoked' WHERE account_id=$1 AND sub_account_id=$2 AND name=$3`, [...place, marker]);
  await db.query(`UPDATE phone.objects SET data='{"status":"released"}',released_at=now() WHERE account_id=$1 AND sub_account_id=$2 AND kind='number'`, place);
  await db.query('UPDATE email_domains SET deleted_at=now() WHERE account_id=$1 AND sub_account_id=$2', place);
  await db.query('UPDATE workflows SET deleted_at=now() WHERE account_id=$1 AND sub_account_id=$2', place);
  await db.query(`INSERT INTO activity_log(account_id,sub_account_id,id,principal_kind,principal_id,action,action_class,undo_of)
    VALUES ($1,$2,gen_random_uuid(),'user','owner','activity-log.undo','reversible',$3)`, [...place, entry]);
  expect(await compare(false)).toMatchObject({ pausedWorkflows: 0, connections: { googleCalendar: false, metaMessaging: false } });
  const stuck = await read<Detail>('cloud.stuck.list', { missingStep: 'googleConnected' });
  expect(stuck.subAccounts.find((s) => s.id === acme)).toMatchObject({ reasons: ['missing-setup', 'disconnected'] });
});

it('counts a mirrored failed send once and excludes content and provider failures from staff responses and Activity', async () => {
  const db = h.pools.migrator;
  const accountId = h.world.account('Harbor').id;
  const sub = h.world.subAccount('Birch').id;
  const contact = ok<{ id: string }>(await h.as(OWNER, { subAccount: 'Birch' }).driver('rest').call('contacts.create', { firstName: marker, email: `${marker}@example.org` }));
  const conversation = newId();
  const message = newId();
  await db.query(`INSERT INTO conversations(account_id,sub_account_id,id,contact_id,channel) VALUES ($1,$2,$3,$4,'email')`, [accountId, sub, conversation, contact.id]);
  await db.query(`INSERT INTO messages(account_id,sub_account_id,id,conversation_id,contact_id,kind,direction,channel,body,status,status_detail,at)
    VALUES ($1,$2,$3,$4,$5,'message','outbound','email',$6,'undelivered',$6,now())`, [accountId, sub, message, conversation, contact.id, marker]);
  await db.query(`INSERT INTO email_messages(account_id,sub_account_id,id,message_id,from_address,to_addresses,subject,html,purpose,status,status_detail,via,created_by_kind,created_by_id)
    SELECT $1,$2,gen_random_uuid(),ref,'test@example.org',ARRAY['one@example.org'],$4,$4,'marketing','bounced',$4,'ours','user','owner'
    FROM unnest(ARRAY[$3::uuid,NULL]) ref`, [accountId, sub, message, marker]);
  const detail = await read<Detail>('cloud.accounts.get', { accountId });
  expect(detail.subAccounts.find((s) => s.id === sub)).toMatchObject({ failedSends: 2 });
  expect(detail.subAccounts.find((s) => s.id !== sub)).toMatchObject({ failedSends: 0 });
  await read('cloud.accounts.list', {});
  await read('cloud.stuck.list', {});
  await read('cloud.partners.list', { from: '2026-01-01T00:00:00Z', to: '2027-01-01T00:00:00Z' });
  const log = await db.query(`SELECT e.*, l.* FROM activity_log e LEFT JOIN activity_log_lines l ON l.account_id=e.account_id AND l.entry_id=e.id
    WHERE e.principal_id=$1`, [operator]);
  expect(log.rows.length).toBeGreaterThan(3);
  expect(JSON.stringify(log.rows)).not.toContain(marker);
});

it('uses live Wallet totals including reservations, signed credits and the UTC month boundary, even without billing', async () => {
  const db = h.pools.migrator;
  const account = newId();
  const sub = newId();
  const available = newId();
  const reserved = newId();
  await db.query("INSERT INTO accounts(id,name,kind) VALUES ($1,'New customer','agency')", [account]);
  await db.query(`INSERT INTO wallet.ledger_account(id,code,ledger,type,account_id,sub_account_id,liability_holder)
    SELECT id,id::text,'USD','liability',$1,$2,'platform' FROM unnest($3::uuid[]) id`, [account, sub, [available, reserved]]);
  await db.query(`INSERT INTO wallet.balance_row(id,kind,account_id,sub_account_id,ledger,available_account_id,reserved_account_id,available,reserved)
    VALUES (gen_random_uuid(),'slice',$1,$2,'USD',$3,$4,700,300)`, [account, sub, available, reserved]);
  await db.query(`INSERT INTO wallet.line(id,ledger,account_id,sub_account_id,kind,debit_account_id,credit_account_id,amount,op_id,applied_at)
    SELECT gen_random_uuid(),'USD',$1,$2,kind,$3,$4,amount,gen_random_uuid()::text,date_trunc('month',now(),'UTC') + delta
      FROM (VALUES ('charge',200,interval '0'),('settle',30,interval '0'),('credit',50,interval '0'),('charge',500,interval '-1 second')) x(kind,amount,delta)`,
  [account, sub, available, reserved]);
  for (const name of ['first', 'second', 'departed']) {
    const id = newId();
    await db.query(`INSERT INTO users(account_id,id,name,email,reach,deactivated_at)
      VALUES ($1,$2,$3,$4,'all',CASE WHEN $3='departed' THEN now() END)`, [account, id, name, `${name}@example.org`]);
    await db.query("INSERT INTO account_user_roles(account_id,user_id,built_in) VALUES ($1,$2,'owner')", [account, id]);
  }
  const list = await read<{ accounts: { id: string }[] }>('cloud.accounts.list', { billingStatus: 'none' });
  expect(list.accounts.find((a) => a.id === account)).toMatchObject({
    billingStatus: 'none', planId: null, trialEndsAt: null, ownerEmails: ['first@example.org', 'second@example.org'],
    walletBalance: { amountMicros: 1000, currency: 'USD' }, spentThisMonth: { amountMicros: 180, currency: 'USD' },
  });
});

it('attributes a User action once by its lines and ignores jobs, support and billing at the seven-day boundary', async () => {
  const db = h.pools.migrator;
  const accountId = h.world.account('Kestrel').id;
  const sub = h.world.subAccount('Kestrel').id;
  const entry = newId();
  await db.query("UPDATE sub_accounts SET created_at=now()-interval '10 days' WHERE id=$1", [sub]);
  await db.query(`INSERT INTO activity_log(account_id,sub_account_id,id,principal_kind,principal_id,action,action_class,at)
    VALUES ($1,NULL,$3,'user','owner','contacts.create','reversible',now()-interval '7 days'),
           ($1,$2,gen_random_uuid(),'operator','staff','contacts.get','irreversible',now()),
           ($1,$2,gen_random_uuid(),'workflow','job','contacts.update','reversible',now()),
           ($1,$2,gen_random_uuid(),'user','owner','billing.change','reversible',now())`, [accountId, sub, entry]);
  await db.query(`INSERT INTO activity_log_lines(account_id,entry_id,line,sub_account_id,record_kind,record_id,version_after)
    SELECT $1,$3,n,$2,'contact',gen_random_uuid(),1 FROM generate_series(0,1) n`, [accountId, sub, entry]);
  const detail = async (days: number) => (await read<Detail>('cloud.accounts.get', { accountId, days })).subAccounts[0];
  expect((await detail(7))?.activityCounts.userActions).toBe(0);
  expect((await detail(8))?.activityCounts.userActions).toBe(1);
  const stuck = async (inactiveDays: number, afterDays = 10) => (await read<Detail>('cloud.stuck.list', { afterDays, inactiveDays })).subAccounts.find((s) => s.id === sub);
  expect(await stuck(7)).toMatchObject({ accountId, ageDays: 10, reasons: ['missing-setup', 'inactive'] });
  expect(await stuck(8)).toBeUndefined();
  expect(await stuck(7, 11)).toBeUndefined();
  await db.query(`INSERT INTO activity_log(account_id,sub_account_id,id,principal_kind,principal_id,on_behalf_of,action,action_class,at)
    VALUES ($1,$2,gen_random_uuid(),'connected-assistant','grant','owner','contacts.update','reversible',now())`, [accountId, sub]);
  expect((await detail(7))?.activityCounts.userActions, 'an assistant acting for a User is that User at work').toBe(1);
  expect(await stuck(7)).toBeUndefined();
  await db.query("DELETE FROM activity_log WHERE account_id=$1 AND principal_kind='connected-assistant'", [accountId]);
  await db.query('UPDATE sub_accounts SET paused_at=now() WHERE id=$1', [sub]);
  expect(await stuck(7)).toBeUndefined();
  expect((await detail(8))?.pausedAt).toBeTypeOf('string');
  await db.query('UPDATE sub_accounts SET deleted_at=now() WHERE id=$1', [sub]);
  expect(await detail(8)).toBeUndefined();
});

it('pages by ID over more than one batch and filters before taking a page', async () => {
  const db = h.pools.migrator;
  const created = await db.query<{ id: string }>(`INSERT INTO accounts(id,name,kind,created_at)
    SELECT gen_random_uuid(),'Customer '||n,'single-business',now()-interval '14 days' FROM generate_series(1,105) n RETURNING id`);
  const ids = created.rows.map((r) => r.id).sort();
  const first = ids[0];
  if (!first) throw new Error('No customers');
  await db.query('UPDATE accounts SET purged_at=now(),closed_at=now() WHERE id=$1', [first]);
  type Accounts = { accounts: { id: string }[]; nextCursor: string | null };
  const list = (args: object) => read<Accounts>('cloud.accounts.list', { kind: 'single-business', inactiveDays: 14, ...args });
  const page = await list({});
  expect(page.accounts).toHaveLength(50);
  expect(page.nextCursor).toBeTruthy();
  const next = await list({ cursor: page.nextCursor, limit: 100 });
  expect(next.nextCursor).toBeNull();
  expect([...page.accounts, ...next.accounts].map((a) => a.id)).toEqual(ids.slice(1));
  const max = await list({ limit: 100 });
  expect(max.accounts).toHaveLength(100);
  expect((await list({ cursor: max.nextCursor })).accounts.map((a) => a.id)).toEqual(ids.slice(101));
  const missing = await h.staffOperator().driver('internal').call('cloud.accounts.get', { accountId: first });
  expect(missing).toMatchObject({ ok: false, error: { code: 'not_found' } });
});
