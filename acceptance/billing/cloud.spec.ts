// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import type { Bindings } from '../../tests/src/acceptance/types.ts';
import { owner } from '../_support/account.ts';
import { staffOperator } from '../account/helpers-accounts.ts';

const period = { from: '2026-01-01T00:00:00Z', to: '2026-02-01T00:00:00Z' };
const tool = 'cloud.partners.list';

export default {
  'billing.cloud-partners.ac1': async ({ h, expect }) => {
    const partner = h.world.account('Harbor').id;
    const recruiter = h.world.account('Kestrel').id;
    const buyer = h.world.account('Juniper').id;
    const db = h.pools.migrator;
    for (const [id, code] of [[partner, 'harbor'], [recruiter, 'kestrel']]) {
      await db.query(`INSERT INTO partners.partners(account_id,code,plan_id,terms,status)
        SELECT $1,$2,id,terms,'active' FROM partners.plans WHERE name='Standard Affiliate'`, [id, code]);
    }
    await db.query(`INSERT INTO partners.referrals(customer_id,partner_id,recruiter_id,terms,recruiter_terms,signed_up_at,risk)
      SELECT $1,d.account_id,r.account_id,d.terms,r.terms,$4,'Review' FROM partners.partners d, partners.partners r
      WHERE d.account_id=$2 AND r.account_id=$3`, [buyer, partner, recruiter, period.from]);
    await db.query(`INSERT INTO partners.visits(partner_id,kind,at) VALUES ($1,'click',$2),($1,'click',$2),($1,'view',$2),($1,'click',$3)`, [partner, period.from, period.to]);
    await db.query(`WITH payout AS (
      INSERT INTO partners.payouts(partner_id,amount,currency,reference,through) VALUES ($1,100,'USD','private-payout','2026-01-31') RETURNING id
    ) INSERT INTO partners.ledger(partner_id,customer_id,invoice_id,event_key,tier,currency,revenue,commission,occurred_at,payout_id)
      VALUES ($1,$2,'sale','first',1,'USD',1000,100,$4,(SELECT id FROM payout)),
             ($1,$2,'sale','refund',1,'USD',-200,-20,$4,NULL),
             ($1,$2,'second','second',1,'GBP',500,50,$4,NULL),
             ($3,$2,'sale','tier',2,'USD',1000,10,$4,NULL)`, [partner, buyer, recruiter, period.from]);
    const read = async (id: string) => expect.done<{ partners: unknown[] }>(
      await staffOperator(h).call(tool, { ...period, partnerId: id }), 'reading one partner').partners;
    expect.equal(await read(partner), [{
      id: partner, name: 'Harbor', status: 'active', clicks: 2, signups: 1, indirectSignups: 0,
      commissions: [
        { currency: 'GBP', netMicros: 50, heldMicros: 50, paidMicros: 0 },
        { currency: 'USD', netMicros: 80, heldMicros: 0, paidMicros: 100 },
      ],
    }], 'the reversal offsets a paid sale, while the second currency remains held');
    expect.equal(await read(recruiter), [{
      id: recruiter, name: 'Kestrel', status: 'active', clicks: 0, signups: 0, indirectSignups: 1,
      commissions: [{ currency: 'USD', netMicros: 10, heldMicros: 10, paidMicros: 0 }],
    }], 'the second tier belongs only to the recruiter');
  },
  'billing.cloud-partners.ac2': async ({ h, expect }) => {
    expect.refused(await owner(h).call(tool, period), 'unknown_tool', 'a customer cannot read partners');
  },
  'billing.cloud-partners.ac3': async ({ h, expect }) => {
    expect.refused(await staffOperator(h).call(tool, { from: period.to, to: period.from }), 'invalid_input', 'a reversed period');
  },
} satisfies Bindings;
