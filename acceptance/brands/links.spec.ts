// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import type { Harness } from '../../tests/src/boot.ts';
import type { BindingFile, Bindings, Expect } from '../../tests/src/acceptance/types.ts';
import * as P from '../contracts/payments.ts';
import { B, bay, bindDomain, brandNamed, harborDigital, owner, unbindDomain, withBirchInBay, type Brand } from '../_support/brands.ts';
import { ACME_USER, withoutRight } from '../_support/money.ts';
import { paymentAccount } from '../_support/payments.ts';
import { BIRCH_ADMIN, OWNER, call, cast, done, forbidden, loggedBy, open, poll, refused, rest } from '../_support/steps.ts';

const DOMAIN_TOOLS = ['brands.create', 'brands.list', 'brands.domains.add', 'brands.domains.remove'] as const;
const LINK_TOOLS = [...DOMAIN_TOOLS, 'brands.domains.verify', 'brands.links.set', 'clients.update'] as const;
const INVOICE_TOOLS = ['payments.accounts.connect', 'payments.accounts.list', 'payments.events.receive', 'payments.invoices.create', 'payments.invoices.send'] as const;
const LINKS = 'links.bay.example';

async function withBayLinks<T>(h: Harness, expect: Expect, fn: (bay: Brand) => Promise<T>, host = LINKS): Promise<T> {
  return withBirchInBay(h, expect, async (b) => {
    try {
      await bindDomain(h, expect, b.id, host, 'links');
      await done(expect, owner(h), B.LinksSet, { brandId: b.id, host }, `making ${host} Bay's link domain`);
      return await fn(b);
    } finally {
      await unbindDomain(h, expect, b.id, host);
    }
  });
}

async function invoiceByEmail(h: Harness, expect: Expect, contactName: string, subAccount: string, who: string) {
  await paymentAccount(h, expect, subAccount);
  const contact = await cast(h, expect, contactName);
  const d = rest(h, who, subAccount);
  const made = await done(expect, d, P.InvoiceCreate, { contactId: contact.id, lines: [{ description: 'Website care', unitAmount: { amountMicros: 120_000_000, currency: 'USD' }, quantity: 1 }] }, `drafting an invoice for ${contactName}`);
  const mark = h.fakes.email.sent.length;
  const sent = await done(expect, d, P.InvoiceSend, { ids: [made.id], channels: ['email'] }, `sending ${contactName} the invoice by email`);
  const invoice = sent.invoices[0]?.invoice;
  if (!invoice) throw new Error('the send answered no invoice');
  const to = contact.email ?? '';
  const mail = await poll(async () => h.fakes.email.sent.slice(mark).find((m) => m.to.includes(to)) ?? null, `the invoice email to ${contactName}`, 30_000);
  return { invoice, mail, body: `${mail.subject} ${mail.text ?? ''} ${mail.html ?? ''}` };
}

export const uses: BindingFile['uses'] = {
  'brands.links.ac1': LINK_TOOLS,
  'brands.links.ac2': [...LINK_TOOLS, ...INVOICE_TOOLS],
  'brands.links.ac3': [...LINK_TOOLS, ...INVOICE_TOOLS],
  'brands.links.ac6': [...LINK_TOOLS, ...INVOICE_TOOLS],
  'brands.links.ac4': DOMAIN_TOOLS,
  'brands.links.ac5': DOMAIN_TOOLS,
};

export default {
  'brands.links.ac1': async ({ h, expect }) => {
    const host = 'links.bay.example';
    await withBirchInBay(h, expect, async (b) => {
      try {
        const bound = await bindDomain(h, expect, b.id, host, 'links');
        expect.equal(bound.status, 'verified', `${host} passes its ownership check`);
        const set = await done(expect, owner(h), B.LinksSet, { brandId: b.id, host, testFor: h.world.subAccount('Birch').id }, `making ${host} Bay's link domain with a test link for Birch`);
        expect.equal(set.linkHost, host, `Bay's link domain is ${host}`);
        expect.ok(set.testLink !== null && new URL(set.testLink).host === host, `the test link starts with ${host}, got ${String(set.testLink)}`);
        await loggedBy(h, expect, b.id, OWNER, 'setting the link domain');
      } finally {
        await unbindDomain(h, expect, b.id, host);
      }
    });
  },
  'brands.links.ac2': async ({ h, expect }) => {
    await withBayLinks(h, expect, async () => {
      const { invoice, body } = await invoiceByEmail(h, expect, 'Zygmunt', 'Birch', BIRCH_ADMIN);
      expect.ok(body.includes(invoice.payUrl), `the email carries the invoice link ${invoice.payUrl}`);
      expect.equal(new URL(invoice.payUrl).host, LINKS, `the invoice link starts with ${LINKS}, got ${invoice.payUrl}`);
      expect.ok(!/mados|madops/i.test(body), 'the email shows nothing of ours');
    });
  },
  'brands.links.ac3': async ({ h, expect }) => {
    let old = '';
    await withBayLinks(h, expect, async (b) => {
      const { invoice } = await invoiceByEmail(h, expect, 'Zygmunt', 'Birch', BIRCH_ADMIN);
      old = invoice.payUrl;
      expect.equal(new URL(old).host, LINKS, `the invoice link was sent on ${LINKS}, got ${old}`);
      await h.clock.advance(7 * 24 * 3600_000);
      await withBayLinks(h, expect, async () => {
        expect.equal((await brandNamed(h, expect, 'Bay'))?.linkHost, 'go.bay.example', "Bay's link domain is go.bay.example now");
        const opened = await open(h, old);
        expect.ok(opened.status < 400, `Zygmunt opening the old link ${old}: ${opened.status}`);
        const page = await opened.text();
        expect.ok(page.includes(invoice.number), `the old link still opens his invoice ${invoice.number}`);
      }, 'go.bay.example');
      expect.ok(b.id.length > 0, 'Bay is still there');
    });
  },
  'brands.links.ac6': async ({ h, expect }) => {
    const harbor = await harborDigital(h, expect);
    await withBayLinks(h, expect, async () => {
      const { invoice } = await invoiceByEmail(h, expect, 'Ada Lovelace', 'Acme', ACME_USER);
      const host = new URL(invoice.payUrl).host;
      expect.ok(host !== LINKS, `Ada's invoice link never uses Bay's link domain, got ${invoice.payUrl}`);
      expect.equal(host, harbor.linkHost, `it uses the link domain of 'Harbor Digital' (${harbor.linkHost})`);
    });
  },
  'brands.links.ac4': async ({ h, expect }) => {
    const b = await bay(h, expect);
    await done(expect, owner(h), B.DomainAdd, { brandId: b.id, host: 'go.bay.example', purpose: 'links' }, 'adding go.bay.example, not yet checked');
    try {
      refused(expect, await call(owner(h), B.LinksSet, { brandId: b.id, host: 'go.bay.example' }), 'invalid_input', "making it Bay's link domain", 'host');
      expect.equal((await brandNamed(h, expect, 'Bay'))?.linkHost, b.linkHost, "Bay's link domain is unchanged");
    } finally {
      await done(expect, owner(h), B.DomainRemove, { brandId: b.id, host: 'go.bay.example' }, 'removing it');
    }
  },
  'brands.links.ac5': async ({ h, expect }) => {
    const b = await bay(h, expect);
    await done(expect, owner(h), B.DomainAdd, { brandId: b.id, host: 'links.bay.example', purpose: 'links' }, 'adding links.bay.example');
    try {
      await withoutRight(h, 'brands', 'manage-settings', async () => {
        for (const d of h.as('Sam', { subAccount: null }).drivers) forbidden(expect, await call(d, B.LinksSet, { brandId: b.id, host: 'links.bay.example' }), `over ${d.surface}`);
      });
      expect.equal((await brandNamed(h, expect, 'Bay'))?.linkHost, b.linkHost, 'nothing changes');
    } finally {
      await done(expect, owner(h), B.DomainRemove, { brandId: b.id, host: 'links.bay.example' }, 'removing it');
    }
  },
} satisfies Bindings;
