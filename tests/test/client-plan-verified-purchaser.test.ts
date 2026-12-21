// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { randomBytes, randomUUID } from 'node:crypto';
import { readFile } from 'node:fs/promises';
import { afterAll, beforeAll, expect, it } from 'vitest';
import { deliver } from './attack-payments.ts';
import { boot, type Harness } from '../src/index.ts';
import { OWNER, ok, rest } from './attack-account.ts';

let h: Harness;
let plan: string;
let seller: string;
type Invitation = { id: string; email: string; role: { builtIn?: string } };
beforeAll(async () => {
  h = await boot({ engine: true });
  const owner = rest(h, OWNER);
  const brand = h.world.brand('Harbor Digital');
  seller = ok<{account:{id:string}}>(await owner.call('payments.accounts.connect',{provider:'fake'}),'connect isolated payment adapter').account.id;
  ok(await deliver(h,seller,{type:'account.updated',data:{ready:true,requirements:[],lossesCarriedBy:'provider'}}),'report fake payment account ready');
  ok(await owner.call('brands.payment-account.set',{brandId:brand.id,paymentAccountId:seller}),'select the selling account');
  plan = ok<{id:string}>(await owner.call('client-plans.create',{brandId:brand.id,name:'Studio CRM',price:{amountMicros:99_000_000,currency:'USD'},interval:'month',trialDays:0}),'build the monthly agency plan').id;
}, 150_000);
afterAll(async () => { await h?.close(); });

async function purchase(name: string, email: string, approvalPlan?: string) {
  const visitor = h.anonymous('Harbor Digital').driver('rest');
  const checkout = ok<{signupId:string;checkoutId:string;paymentAccountId:string;amountDue:{amountMicros:number;currency:string}}>(
    await visitor.call('client-plans.checkout',{clientPlanId:approvalPlan ?? plan,businessName:name,email}),'open the anonymous checkout',
  );
  expect(checkout.amountDue).toEqual({amountMicros:99_000_000,currency:'USD'});
  expect(checkout.paymentAccountId).toBe(seller);
  const event = { id:'evt_'+randomUUID(), type:'payment.succeeded', data:{paymentId:'pay_'+checkout.checkoutId,checkoutId:checkout.checkoutId,...checkout.amountDue} };
  ok(await deliver(h, seller, event), 'pay the new subscription with the verified fake adapter');
  ok(await deliver(h, seller, event), 'redeliver the same event');
  await h.engine?.settle();
  if (approvalPlan) {
    ok(await rest(h, OWNER).call('client-plans.signups.approve', { signupId: checkout.signupId }), 'approve the paid signup');
  }
  const clients = ok<{clients:{id:string;name:string}[]}>(await rest(h,OWNER).call('clients.list',{q:name}),'read the provisioned business').clients;
  expect(clients.map(c=>c.name)).toEqual([name]);
  const businessId = clients[0]!.id;
  const ownerHere = (await h.signedIn(h.world.user(OWNER).email,{subAccountId:businessId})).driver('rest');
  const invitations = ok<{invitations:Invitation[]}>(await ownerHere.call('users.invitations.list',{}),'read the waiting purchase invitation').invitations;
  expect(invitations).toHaveLength(1);
  expect(invitations[0]).toMatchObject({email,role:{builtIn:'admin'}});
  return {businessId,ownerHere,invitation:invitations[0]!,signupId:checkout.signupId};
}

async function accept(email: string, businessId: string) {
  await expect.poll(() => h.fakes.email.sent.filter(item=>item.to.includes(email)).length, {timeout:15_000}).toBeGreaterThan(0);
  const mail=h.fakes.email.sent.filter(item=>item.to.includes(email)).at(-1)!;
  const url=new URL((mail.text || mail.html || '').match(/https?:\/\/[^\s<>"']+/)![0].replaceAll('&amp;','&'));
  const page=await (await h.browser()).page({host:url.hostname});
  try {
    const secret=randomBytes(20).toString('base64url')+'3!';
    await page.goto(url.href);
    await page.locator('#invite-password').fill(secret);
    await page.locator('#invite-again').fill(secret);
    await page.locator('form button[type=submit]').click();
    await page.waitForURL(current=>current.pathname.startsWith('/s/'+businessId+'/'),{timeout:20_000});
    await page.getByTestId('module-home').waitFor();
  } finally {await page.close();}
  return (await h.signedIn(email,{subAccountId:businessId})).driver('rest');
}

it('allows the original verified buyer to cancel their own purchase as Admin, and refuses another Admin at the same business',async()=>{
  const email='purchaser@north-studio.example';
  const otherEmail='manager@north-studio.example';
  const a=await purchase('North Studio',email);
  ok(await a.ownerHere.call('users.invite',{email:otherEmail,role:{builtIn:'admin'}}),'invite a normal Admin while the buyer has not accepted');
  const manager=await accept(otherEmail,a.businessId);
  const cancel={subAccountId:a.businessId};
  expect(await manager.call('client-plans.cancel',cancel)).toMatchObject({ok:false,error:{code:'forbidden'}});
  const buyer=await accept(email,a.businessId);
  const roles=await h.pools.migrator.query(
    'SELECT ur.built_in FROM sub_account_user_roles ur JOIN users u ON u.account_id=ur.account_id AND u.id=ur.user_id WHERE ur.sub_account_id=$1 AND u.email IN ($2,$3)',
    [a.businessId,email,otherEmail],
  );
  expect(roles.rows).toEqual([{built_in:'admin'},{built_in:'admin'}]);
  const b=await purchase('West Studio','independent@west-studio.example');
  expect((await buyer.call('client-plans.cancel',{subAccountId:b.businessId})).ok).toBe(false);
  expect(await manager.call('client-plans.cancel',cancel)).toMatchObject({ok:false,error:{code:'forbidden'}});
  expect(ok(await buyer.call('client-plans.cancel',cancel),'verified purchaser cancels their own subscription')).toMatchObject({status:'cancelling'});
},150_000);

it('keeps an ordinary new invitation to the same buyer email from acquiring a cancelled purchase invitation’s billing authority',async()=>{
  const email='buyer@south-studio.example';
  const a=await purchase('South Studio',email);
  ok(await a.ownerHere.call('users.invitations.cancel',{id:a.invitation.id}),'cancel the unaccepted purchase invitation');
  const replacement=ok<Invitation>(await a.ownerHere.call('users.invite',{email,role:{builtIn:'admin'}}),'send an ordinary new Admin invitation');
  expect(replacement.id).not.toBe(a.invitation.id);
  await expect.poll(()=>h.fakes.email.sent.filter(item=>item.to.includes(email)).length,{timeout:15_000}).toBe(2);
  const invited=await accept(email,a.businessId);
  expect(await invited.call('client-plans.cancel',{subAccountId:a.businessId})).toMatchObject({ok:false,error:{code:'forbidden'}});
},100_000);

async function withoutNewWorkerBind<T>(run: () => Promise<T>): Promise<T> {
  const db = h.pools.migrator;
  const definition = (await db.query<{ sql: string }>(
    "SELECT pg_get_functiondef('public.account_bind_purchaser_invitation(uuid,uuid)'::regprocedure) AS sql",
  )).rows[0]!.sql;
  const body = /\$function\$[\s\S]*?\$function\$/;
  if (!body.test(definition)) throw new Error('Expected the installed purchaser-binding function body');
  await db.query(definition.replace(body, () => '$function$ BEGIN RETURN; END; $function$'));
  try {
    return await run();
  } finally {
    await db.query(definition);
  }
}

for (const manual of [false, true]) {
  it(`retains the paid buyer when a previous worker completes ${manual ? 'an approved' : 'an automatic'} signup after the migration`, async () => {
    const owner = rest(h, OWNER);
    const approvalPlan = manual ? ok<{ id: string }>(await owner.call('client-plans.create', {
      brandId: h.world.brand('Harbor Digital').id, name: 'Approved Studio CRM',
      price: { amountMicros: 99_000_000, currency: 'USD' }, interval: 'month', approveSignups: true,
    }), 'create the approval-only plan').id : undefined;
    const label = manual ? 'Approval' : 'Automatic';
    const email = manual ? 'studio@approval.example' : 'studio@automatic.example';
    const sale = await withoutNewWorkerBind(() => purchase(`${label} rolling studio`, email, approvalPlan));
    const stored = await h.pools.migrator.query(
      'SELECT purchaser_invitation_id FROM plan_signups WHERE id = $1 AND sub_account_id = $2',
      [sale.signupId, sale.businessId],
    );
    expect(stored.rows).toEqual([{ purchaser_invitation_id: sale.invitation.id }]);
    const subscriber = await accept(email, sale.businessId);
    expect(ok(await subscriber.call('client-plans.cancel', { subAccountId: sale.businessId }), 'accepted purchaser cancels')).toMatchObject({ status: 'cancelling' });
  }, 120_000);
}

it('the rollout backfill uses the purchase invitation even after a reissue, and leaves incomplete or ambiguous history unbound', async () => {
  const email = 'finance@retained-history.example';
  const sale = await purchase('Retained History Studio', email);
  ok(await sale.ownerHere.call('users.invitations.cancel', { id: sale.invitation.id }), 'cancel the waiting first invitation');
  const ordinary = ok<Invitation>(await sale.ownerHere.call('users.invite', { email, role: { builtIn: 'admin' } }), 'an unrelated later invitation to the same address');
  expect(ordinary.id).not.toBe(sale.invitation.id);
  const sql = await readFile(new URL('../../packages/modules/account/migrations/0066_rolling_purchaser_invitation.sql', import.meta.url), 'utf8');
  const backfill = sql.match(/^DO \$\$[\s\S]*?END \$\$;\s*$/m)?.[0];
  if (!backfill) throw new Error('The rollout migration must contain its one-time repair');
  const db = await h.pools.migrator.connect();
  try {
    for (const history of ['retained', 'missing', 'ambiguous', 'unidentified'] as const) {
      await db.query('BEGIN');
      try {
        const refs = await db.query<{ setup_tx: string; later_tx: string }>(`
          SELECT e.txid::text AS setup_tx, later.txid::text AS later_tx
            FROM outbox_events e JOIN outbox_events first ON first.txid=e.txid AND first.account_id=e.account_id
            JOIN outbox_events later ON later.account_id=e.account_id AND later.sub_account_id=first.sub_account_id
           WHERE e.event_type='client-plans.signup.set-up' AND e.data->>'signupId'=$1
             AND first.event_type='users.invited' AND first.data->>'invitationId'=$2
             AND later.event_type='users.invited' AND later.data->>'invitationId'=$3
        `, [sale.signupId, sale.invitation.id, ordinary.id]);
        expect(refs.rows).toHaveLength(1);
        const events = refs.rows[0]!;
        expect(events.setup_tx).not.toBe(events.later_tx);
        await db.query('UPDATE plan_signups SET purchaser_invitation_id=NULL WHERE id=$1', [sale.signupId]);
        if (history === 'missing') {
          await db.query("UPDATE outbox_events SET event_type='fixture.unavailable' WHERE txid=$1::xid8 AND event_type='users.invited' AND data->>'invitationId'=$2", [events.setup_tx, sale.invitation.id]);
        }
        if (history === 'ambiguous' || history === 'unidentified') {
          await db.query("UPDATE outbox_events SET txid=$1::xid8 WHERE txid=$2::xid8 AND event_type='users.invited' AND data->>'invitationId'=$3", [events.setup_tx, events.later_tx, ordinary.id]);
        }
        if (history === 'unidentified') {
          await db.query("UPDATE outbox_events SET data=data-'invitationId' WHERE txid=$1::xid8 AND event_type='users.invited' AND data->>'invitationId'=$2", [events.setup_tx, ordinary.id]);
        }
        await db.query(backfill);
        const restored = await db.query('SELECT purchaser_invitation_id FROM plan_signups WHERE id=$1', [sale.signupId]);
        expect(restored.rows, history).toEqual([{ purchaser_invitation_id: history === 'retained' ? sale.invitation.id : null }]);
      } finally {
        await db.query('ROLLBACK');
      }
    }
  } finally {
    db.release();
  }
  const laterAdmin = await accept(email, sale.businessId);
  expect(await laterAdmin.call('client-plans.cancel', { subAccountId: sale.businessId })).toMatchObject({ ok: false, error: { code: 'forbidden' } });
}, 150_000);

it('keeps the rollout proof and trigger functions private to the database', async () => {
  const result = await h.pools.migrator.query(`
    SELECT has_function_privilege('mados_app', 'public.account_signup_invitation_evidence(uuid,uuid,xid8)', 'EXECUTE') AS evidence,
      has_function_privilege('mados_app', 'public.account_finish_legacy_purchaser_invitation()', 'EXECUTE') AS bind,
      has_column_privilege('mados_app', 'public.plan_signups', 'purchaser_invitation_id', 'UPDATE') AS editable`);
  expect(result.rows).toEqual([{ evidence: false, bind: false, editable: false }]);
});
