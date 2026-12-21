// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { createHash } from 'node:crypto';
import type { Harness } from '../../tests/src/boot.ts';
import type { Driver, Outcome } from '../../tests/src/drivers.ts';
import type { BindingFile, Bindings, Expect } from '../../tests/src/acceptance/types.ts';
import { c, doc, type Component } from '../builder/helpers.ts';
import * as PL from '../contracts/platform.ts';
import type { Out } from '../contracts/shared.ts';
import { fresh, opportunity, pipeline } from '../_support/crm.ts';
import { funded } from '../_support/email.ts';
import { ACCOUNT_TOOLS as TEXTING_TOOLS, channelAccount } from '../_support/messaging.ts';
import { ACME_ADMIN, ACME_USER, P, clockDay, loggedByAssistant, oneTime, paymentAccount, product, readInvoice, tokenOf, usd, withPaymentsRights } from '../_support/payments.ts';
import { C, R, ada, bob, call, cast, done, forbidden, many, mentions, poll, refused, rest, undoLast } from '../_support/steps.ts';

type Document = Out<typeof P.DocumentGet>;
type Template = Out<typeof P.DocumentTemplateCreate>;

const TEMPLATE = ['payments.documents.templates.create', 'payments.documents.templates.get'] as const;
const MAKE = [...TEMPLATE, 'contacts.create', 'payments.documents.create', 'payments.documents.get', 'wallet.topups.create'] as const;
const SEND = [...MAKE, 'payments.documents.send'] as const;
const SIGN = [...SEND, 'payments.documents.open', 'payments.documents.sign'] as const;
const SELLS = [...SIGN, 'payments.accounts.connect', 'payments.accounts.list', 'payments.events.receive', 'payments.products.create', 'payments.invoices.pdf'] as const;

const print = (body: Component[]) => ({ ...doc('print', body), kind: 'print' as const });

const TERMS = 'The work starts on the first Monday after signing.';

async function agreement(h: Harness, expect: Expect, options: { body?: Component[]; items?: { priceId: string; quantity: number }[]; payment?: 'none' | 'on-sign' | 'invoice-after' } = {}): Promise<Template> {
  const body = options.body ?? [c('heading', { text: 'Service agreement for {{contact.first_name}}' }), c('text', { text: TERMS }), c('signature', { signer: 'Client' })];
  return done(
    expect,
    rest(h, ACME_ADMIN),
    P.DocumentTemplateCreate,
    { title: fresh('Service agreement'), body: print(body), ...(options.items ? { items: options.items } : {}), ...(options.payment ? { payment: options.payment } : {}) },
    "making the 'Service agreement' template",
  );
}

async function selling(h: Harness, expect: Expect, payment: 'on-sign' | 'invoice-after'): Promise<Template> {
  await paymentAccount(h, expect);
  const kit = await product(h, expect, { name: fresh('Starter kit'), oneTime: usd(49), monthly: null });
  const body = [c('heading', { text: 'Service agreement for {{contact.first_name}}' }), c('line-items'), c('totals'), c('signature', { signer: 'Client' })];
  return agreement(h, expect, { body, items: [{ priceId: oneTime(kit).id, quantity: 1 }], payment });
}

async function documentFor(h: Harness, expect: Expect, template: Template, signers: readonly { id: string }[], ordered = true, extra: { expiresOn?: string } = {}, who = ACME_USER): Promise<Document> {
  const recipients = signers.map((s, i) => ({ contactId: s.id, role: 'signer' as const, ...(ordered ? { order: i + 1 } : {}) }));
  return done(expect, rest(h, who), P.DocumentCreate, { templateId: template.id, recipients, ...extra }, 'making the document');
}

async function sendIt(h: Harness, expect: Expect, id: string, channels: ('email' | 'sms')[] = ['email'], who = ACME_USER): Promise<Document> {
  await funded(h, expect);
  const out = await done(expect, rest(h, who), P.DocumentSend, { ids: [id], channels }, `sending the document by ${channels.join(' and ')}`);
  const sent = out.documents[0];
  if (!sent) throw new Error('the send answered no document');
  return sent;
}

const read = (h: Harness, expect: Expect, id: string): Promise<Document> => done(expect, rest(h, ACME_USER), P.DocumentGet, { id }, 'reading the document');

async function settle(h: Harness): Promise<void> {
  for (let i = 0; i < 3; i++) {
    await h.engine?.settle();
    await h.dispatch?.settle();
  }
}

async function once(h: Harness, expect: Expect, id: string, until: (d: Document) => boolean, what: string): Promise<Document> {
  return poll(async () => {
    await settle(h);
    const d = await read(h, expect, id);
    return until(d) ? d : null;
  }, what, 30_000);
}

const linkOf = (d: Document, contactId: string): string | null => d.recipients.find((r) => r.contactId === contactId)?.url ?? null;
const recipientOf = (d: { recipients: Document['recipients'] }, contactId: string) => {
  const r = d.recipients.find((x) => x.contactId === contactId);
  if (!r) throw new Error(`${contactId} is no recipient of the document`);
  return r;
};

const device = (h: Harness, n: number, browser: string): Driver => h.visitor({ address: `203.0.113.${n}`, userAgent: browser, subAccount: 'Acme', brand: 'Harbor Digital' }).driver;
const visitorOf = (h: Harness): Driver => device(h, 9, 'Mozilla/5.0 (Macintosh) Safari/605');

const typed = (name: string) => ({ kind: 'typed' as const, value: name });

const mailTo = (h: Harness, address: string | null, mark: number) => h.fakes.email.sent.slice(mark).filter((m) => address !== null && m.to.map((t) => t.toLowerCase()).includes(address.toLowerCase()));
const smsTo = (h: Harness, phone: string | null, mark: number) => h.fakes.sms.sent.slice(mark).filter((m) => phone !== null && m.to === phone);
const textOf = (m: { subject?: string | null; text?: string | null; html?: string | null }) => `${m.subject ?? ''} ${m.text ?? ''} ${m.html ?? ''}`;

const sha = (base64: string) => createHash('sha256').update(Buffer.from(base64, 'base64')).digest('hex');
const code = (outcome: Outcome) => (outcome.ok ? 'ok' : outcome.error.code);

export const uses: BindingFile['uses'] = {
  'payments.document.template.ac1': [...TEMPLATE, 'contacts.create', 'pipelines.create', 'opportunities.create', 'payments.documents.templates.preview'],
  'payments.document.template.ac2': [...TEMPLATE, 'payments.documents.templates.update'],
  'payments.document.template.ac3': ['payments.documents.templates.create', 'custom-fields.create', 'custom-fields.list', 'custom-fields.delete'],
  'payments.document.template.ac4': [...TEMPLATE, 'payments.documents.templates.update', 'payments.documents.template-versions.list', 'activity-log.undo'],
  'payments.document.template.ac5': [...TEMPLATE, 'payments.documents.templates.update', 'payments.documents.template-versions.list'],
  'payments.document.send.ac1': [...SEND],
  'payments.document.send.ac2': [...SEND, ...TEXTING_TOOLS],
  'payments.document.send.ac3': [...SEND],
  'payments.document.send.ac4': [...SEND],
  'payments.document.send.ac5': [...SIGN, 'payments.documents.withdraw'],
  'payments.document.send.ac6': [...SEND, 'contacts.import.start', 'contacts.import.get', 'approvals.list'],
  'payments.document.send.ac7': [...SELLS, 'payments.documents.withdraw'],
  'payments.document.sign.ac1': [...SIGN],
  'payments.document.sign.ac2': [...SIGN, 'payments.documents.templates.update', 'payments.documents.pdf', 'contacts.update'],
  'payments.document.sign.ac4': [...SIGN, 'payments.documents.decline'],
  'payments.document.sign.ac5': [...SEND],
  'payments.document.sign.ac6': [...SIGN],
  'payments.document.sign.ac3': [...SIGN],
  'payments.document.pay.ac1': [...SELLS],
  'payments.document.pay.ac2': [...SELLS],
  'payments.document.pay.ac3': [...SELLS],
  'payments.document.pay.ac4': [...SELLS],
};

export async function signBeforeTurn(h: Harness, expect: Expect): Promise<void> {
    const [a, b] = [await ada(h, expect), await bob(h, expect)];
    const mark = h.fakes.email.sent.length;
    const sent = await sendIt(h, expect, (await documentFor(h, expect, await agreement(h, expect), [a, b])).id);
    await settle(h);
    expect.equal(mailTo(h, b.email, mark).length, 0, 'Bob is sent no link before his turn');
    const bobLink = linkOf(sent, b.id) ?? linkOf(await read(h, expect, sent.id), b.id);
    expect.ok(bobLink !== null, "Bob's own link exists, though it is not sent to him yet");
    const page = await done(expect, visitorOf(h), P.DocumentOpen, { token: tokenOf(bobLink ?? '') }, 'Bob opening his link before his turn');
    expect.equal([page.you.yourTurn, page.pdfBase64 !== null], [false, true], 'he can view the document, and it is not his turn');
    const said = refused(expect, await call(visitorOf(h), P.DocumentSign, { token: tokenOf(bobLink ?? ''), signature: typed('Bob') }), 'invalid_input', 'Bob trying to sign before Ada', 'token');
    mentions(expect, said, ['signer'], 'the page says it waits for the earlier signer, by role');
    expect.ok(!said.toLowerCase().includes((a.email ?? '@').toLowerCase()), `it never names Ada's email: ${said}`);
    const now = await read(h, expect, sent.id);
    expect.equal([recipientOf(now, a.id).status === 'signed', recipientOf(now, b.id).status === 'signed'], [false, false], 'nothing is signed');
    await done(expect, visitorOf(h), P.DocumentSign, { token: tokenOf(linkOf(sent, a.id) ?? ''), signature: typed('Ada Lovelace') }, 'Ada signing');
    await once(h, expect, sent.id, () => mailTo(h, b.email, mark).length > 0, 'Bob to be sent his link');
}

export default {
  'payments.document.template.ac1': async ({ h, expect }) => {
    const a = await ada(h, expect);
    const sales = await pipeline(h, expect, 'Sales');
    const deal = await opportunity(h, expect, sales, 'Proposal', { name: fresh('Website build'), contactId: a.id, units: 5_000 });
    const template = await agreement(h, expect, { body: [c('heading', { text: 'Service agreement' }), c('field', { path: 'contact.first_name' }), c('field', { path: 'opportunity.value' }), c('signature', { signer: 'Client' })] });
    const shown = await done(expect, rest(h, ACME_ADMIN), P.DocumentTemplatePreview, { id: template.id, contactId: a.id, recordId: deal.id }, 'previewing it for Ada');
    const name = shown.fields.find((f) => f.path === 'contact.first_name');
    const value = shown.fields.find((f) => f.path === 'opportunity.value');
    expect.equal(name?.value, 'Ada', `the preview shows Ada's name: ${JSON.stringify(shown.fields)}`);
    expect.ok(value !== undefined && /5,?000/.test(value.value), `the preview shows the Opportunity's value: ${JSON.stringify(shown.fields)}`);
    for (const f of [name, value]) expect.ok(f !== undefined && f.label.trim() !== '' && f.label !== f.path && !f.label.includes('.') && !f.label.includes('_'), `${f?.path ?? 'a field'} shows under a readable label, got "${f?.label ?? ''}"`);
  },

  'payments.document.template.ac2': async ({ h, expect }) => {
    const template = await agreement(h, expect);
    await withPaymentsRights(h, ['view', 'create', 'edit', 'delete', 'send'], async () => {
      forbidden(expect, await call(rest(h, 'Sam'), P.DocumentTemplateUpdate, { id: template.id, title: 'Changed by Sam' }), "changing 'Service agreement' without manage settings in Payments");
    });
    const now = await done(expect, rest(h, ACME_ADMIN), P.DocumentTemplateGet, { id: template.id }, 'reading the template');
    expect.equal([now.title, now.version], [template.title, template.version], 'the template is unchanged');
  },

  'payments.document.template.ac3': async ({ h, expect }) => {
    const admin = rest(h, ACME_ADMIN);
    const list = await done(expect, admin, R.CustomFieldList, { kind: 'contact' }, 'listing custom fields');
    const contract = list.fields.find((f) => f.key === 'contract') ?? (await done(expect, admin, R.CustomFieldCreate, { kind: 'contact', name: 'Contract', type: 'file' }, "adding the field 'Contract'"));
    await done(expect, admin, R.CustomFieldDelete, { ids: [contract.id] }, "deleting the field 'Contract'");
    const body = print([c('heading', { text: 'Service agreement' }), c('field', { path: 'contact.contract' }), c('signature', { signer: 'Client' })]);
    const outcome = await call(admin, P.DocumentTemplateCreate, { title: fresh('Service agreement'), body });
    mentions(expect, refused(expect, outcome, 'invalid_input', 'saving a template that uses the deleted field', 'body'), ['contact.contract'], 'the error names the missing field');
  },

  'payments.document.template.ac4': async ({ h, expect }) => {
    const admin = rest(h, ACME_ADMIN);
    const template = await agreement(h, expect);
    const changed = print([c('heading', { text: 'Service agreement for {{contact.first_name}}' }), c('text', { text: 'The work starts on the first day of the month after signing.' }), c('signature', { signer: 'Client' })]);
    const v2 = await done(expect, admin, P.DocumentTemplateUpdate, { id: template.id, body: changed }, 'changing the terms');
    expect.ok(v2.version > template.version, 'the change is a new version');
    await undoLast(h, expect, admin, template.id, 'undoing the change');
    const back = await done(expect, admin, P.DocumentTemplateGet, { id: template.id }, 'reading the template');
    expect.ok(JSON.stringify(back.body).includes(TERMS) && !JSON.stringify(back.body).includes('first day of the month'), 'the earlier terms are back');
    const versions = (await done(expect, admin, P.DocumentTemplateVersions, { templateId: template.id }, 'reading its history')).versions.map((v) => v.version);
    expect.ok(versions.includes(template.version) && versions.includes(v2.version), `both versions stay in its history: ${versions.join(', ')}`);
  },

  'payments.document.template.ac5': async ({ h, expect }) => {
    const template = await agreement(h, expect);
    const assistant = h.assistant(ACME_ADMIN, { subAccount: 'Acme' });
    const body = print([
      c('heading', { text: 'Service agreement for {{contact.first_name}}' }),
      c('text', { text: TERMS }),
      c('heading', { text: 'Payment terms' }),
      c('text', { text: 'Invoices are due within 14 days.' }),
      c('signature', { signer: 'Client' }),
    ]);
    const changed = await done(expect, assistant.driver('mcp'), P.DocumentTemplateUpdate, { id: template.id, body }, 'the assistant adding a payment terms section');
    expect.ok(changed.version > template.version, 'a new version exists');
    const versions = (await done(expect, rest(h, ACME_ADMIN), P.DocumentTemplateVersions, { templateId: template.id }, 'reading its history')).versions.map((v) => v.version);
    expect.ok(versions.includes(changed.version), `the new version is in its history: ${versions.join(', ')}`);
    await loggedByAssistant(h, expect, template.id, assistant.grant.id, ACME_ADMIN, 'the change');
  },

  'payments.document.send.ac1': async ({ h, expect }) => {
    const [a, b] = [await ada(h, expect), await bob(h, expect)];
    const made = await documentFor(h, expect, await agreement(h, expect), [a, b]);
    const mark = h.fakes.email.sent.length;
    const sent = await sendIt(h, expect, made.id);
    const link = linkOf(sent, a.id);
    expect.ok(link !== null, 'Ada has her own link');
    await settle(h);
    expect.ok(mailTo(h, a.email, mark).some((m) => link !== null && textOf(m).includes(link)), 'Ada gets her own link at once');
    expect.equal([recipientOf(await read(h, expect, made.id), b.id).status, mailTo(h, b.email, mark).length], ['waiting', 0], 'Bob gets nothing yet');
  },

  'payments.document.send.ac2': async ({ h, expect }) => {
    await channelAccount(h, expect, 'Acme main number');
    const b = await bob(h, expect);
    const made = await documentFor(h, expect, await agreement(h, expect), [b]);
    const mark = h.fakes.sms.sent.length;
    const sent = await sendIt(h, expect, made.id, ['sms']);
    const link = linkOf(sent, b.id);
    expect.ok(link !== null, 'Bob has his own link');
    const texts = await poll(async () => {
      await settle(h);
      const got = smsTo(h, b.phone, mark);
      return got.length ? got : null;
    }, `a text to ${b.phone ?? 'Bob'}`, 20_000);
    expect.ok(texts.some((m) => link !== null && m.body.includes(link)), `the SMS to Bob has his own signing link: ${texts.map((m) => m.body).join(' | ')}`);
  },

  'payments.document.send.ac3': async ({ h, expect }) => {
    const a = await ada(h, expect);
    const template = await agreement(h, expect);
    await funded(h, expect);
    const mark = h.fakes.email.sent.length;
    await withPaymentsRights(h, ['view', 'create', 'edit', 'delete'], async () => {
      const made = await documentFor(h, expect, template, [a], true, {}, 'Sam');
      forbidden(expect, await call(rest(h, 'Sam'), P.DocumentSend, { ids: [made.id], channels: ['email'] }), 'sending it without send in Payments');
      expect.equal(recipientOf(await read(h, expect, made.id), a.id).url, null, 'Ada has no link');
    });
    await settle(h);
    expect.equal(mailTo(h, a.email, mark).length, 0, 'nothing is sent');
  },

  'payments.document.send.ac4': async ({ h, expect }) => {
    const cy = await cast(h, expect, 'Cy');
    expect.equal(cy.phone ?? null, null, 'Cy has no phone');
    const made = await documentFor(h, expect, await agreement(h, expect), [cy]);
    await funded(h, expect);
    const mark = { sms: h.fakes.sms.sent.length, email: h.fakes.email.sent.length };
    const outcome = await call(rest(h, ACME_USER), P.DocumentSend, { ids: [made.id], channels: ['sms'] });
    mentions(expect, refused(expect, outcome, 'invalid_input', 'sending Cy a document by SMS', 'channels'), ['Cy', 'phone'], 'the error says Cy has no phone');
    await settle(h);
    expect.equal([h.fakes.sms.sent.length - mark.sms, mailTo(h, cy.email, mark.email).length, (await read(h, expect, made.id)).status], [0, 0, 'draft'], 'nothing is sent');
  },

  'payments.document.send.ac5': async ({ h, expect }) => {
    const a = await ada(h, expect);
    const sent = await sendIt(h, expect, (await documentFor(h, expect, await agreement(h, expect), [a])).id);
    const link = linkOf(sent, a.id);
    if (link === null) throw new Error('Ada has no link');
    await done(expect, rest(h, ACME_USER), P.DocumentWithdraw, { id: sent.id }, 'withdrawing it before she signs');
    const page = await done(expect, visitorOf(h), P.DocumentOpen, { token: tokenOf(link) }, 'Ada opening her link');
    mentions(expect, page.closed ?? '', ['withdrawn'], 'the page says the document was withdrawn');
    refused(expect, await call(visitorOf(h), P.DocumentSign, { token: tokenOf(link), signature: typed('Ada Lovelace') }), 'invalid_input', 'signing it anyway', 'token');
    expect.equal(recipientOf(await read(h, expect, sent.id), a.id).status === 'signed', false, 'nothing can be signed');
  },

  'payments.document.send.ac7': async ({ h, expect }) => {
    const [a, b] = [await ada(h, expect), await bob(h, expect)];
    const sent = await sendIt(h, expect, (await documentFor(h, expect, await selling(h, expect, 'on-sign'), [a, b])).id);
    const paid = await done(expect, visitorOf(h), P.DocumentSign, { token: tokenOf(linkOf(sent, a.id) ?? ''), signature: typed('Ada Lovelace'), card: P.FAKE_CARD }, 'Ada signing and paying by card');
    expect.equal(paid.payment?.paid, true, 'her payment goes through');
    const said = refused(expect, await call(rest(h, ACME_USER), P.DocumentWithdraw, { id: sent.id }), 'invalid_input', 'withdrawing it after her payment', 'id');
    mentions(expect, said, ['payment', 'refund'], 'the error says a payment was taken and must be refunded first');
    const now = await read(h, expect, sent.id);
    expect.equal([now.status, recipientOf(now, a.id).status, recipientOf(now, b.id).status === 'signed'], ['sent', 'signed', false], 'the document stays as it was');
  },

  'payments.document.send.ac6': async ({ h, expect }) => {
    const stamp = fresh('bulk').replace(/\W+/g, '-').toLowerCase();
    const ids = await many(h, expect, 30, (i) => ({ firstName: `Guest${i}`, email: `${stamp}-${i}@example.com` }));
    const made = await documentFor(h, expect, await agreement(h, expect), ids.map((id) => ({ id })), false);
    await funded(h, expect);
    const mark = h.fakes.email.sent.length;
    const assistant = h.assistant(ACME_USER, { subAccount: 'Acme' }).driver('mcp');
    refused(expect, await call(assistant, P.DocumentSend, { ids: [made.id], channels: ['email'] }), 'approval_required', 'the assistant sending it to 30 Contacts at once');
    const waiting = (await done(expect, rest(h, ACME_USER), PL.ApprovalList, { status: 'waiting' }, 'reading the Approvals list')).approvals;
    expect.ok(waiting.some((a) => a.tool === 'payments.documents.send'), 'the send waits in the Approvals list');
    await settle(h);
    const reached = h.fakes.email.sent.slice(mark).filter((m) => m.to.some((t) => t.toLowerCase().startsWith(`${stamp}-`)));
    expect.equal([reached.length, (await read(h, expect, made.id)).status], [0, 'draft'], 'nothing goes until someone approves');
  },

  'payments.document.sign.ac1': async ({ h, expect }) => {
    const [a, b] = [await ada(h, expect), await bob(h, expect)];
    const sent = await sendIt(h, expect, (await documentFor(h, expect, await agreement(h, expect), [a, b])).id);
    const adaLink = linkOf(sent, a.id);
    if (adaLink === null) throw new Error('Ada has no link');
    const adaDevice = device(h, 21, 'Mozilla/5.0 (Windows NT 10.0) Edge/130');
    await done(expect, adaDevice, P.DocumentOpen, { token: tokenOf(adaLink) }, 'Ada opening her link');
    await done(expect, adaDevice, P.DocumentSign, { token: tokenOf(adaLink), signature: typed('Ada Lovelace') }, 'Ada signing');
    const turned = await once(h, expect, sent.id, (d) => linkOf(d, b.id) !== null, "Bob's link");
    const bobLink = linkOf(turned, b.id) ?? '';
    const mark = h.fakes.email.sent.length;
    const bobDevice = device(h, 22, 'Mozilla/5.0 (iPhone) Mobile Safari/604');
    await done(expect, bobDevice, P.DocumentOpen, { token: tokenOf(bobLink) }, 'Bob opening his link');
    await done(expect, bobDevice, P.DocumentSign, { token: tokenOf(bobLink), signature: typed('Bob') }, 'Bob signing');
    const completed = await once(h, expect, sent.id, (d) => d.status === 'completed', 'the document to complete');
    expect.ok(completed.sha256 !== null, 'its signed PDF is frozen with its hash');
    await settle(h);
    for (const [who, address] of [['Ada', a.email], ['Bob', b.email]] as const) {
      const mail = mailTo(h, address, mark).find((m) => /signed/i.test(textOf(m)));
      const pdf = (mail?.attachments ?? []).find((f) => f.contentType === 'application/pdf');
      expect.ok(pdf !== undefined && sha(pdf.contentBase64) === completed.sha256, `${who} gets the signed PDF: ${JSON.stringify((mail?.attachments ?? []).map((f) => f.fileName))}`);
    }
    const history = completed.history;
    for (const [who, id, browser] of [['Ada', a.id, 'Edge'], ['Bob', b.id, 'iPhone']] as const) {
      for (const action of ['viewed', 'signed']) {
        const entry = history.find((e) => e.contactId === id && e.action === action);
        expect.ok(entry !== undefined && entry.at !== '' && (entry.device ?? '').includes(browser), `the history lists ${who}'s ${action === 'viewed' ? 'view' : 'signature'} with time and device: ${JSON.stringify(entry ?? null)}`);
      }
    }
  },

  'payments.document.sign.ac2': async ({ h, expect }) => {
    const a = await ada(h, expect);
    const template = await agreement(h, expect);
    const sent = await sendIt(h, expect, (await documentFor(h, expect, template, [a])).id);
    await done(expect, visitorOf(h), P.DocumentSign, { token: tokenOf(linkOf(sent, a.id) ?? ''), signature: typed('Ada Lovelace') }, 'Ada signing');
    const completed = await once(h, expect, sent.id, (d) => d.status === 'completed', 'the document to complete');
    const before = await done(expect, rest(h, ACME_USER), P.DocumentPdf, { id: sent.id }, 'the signed PDF');
    const admin = rest(h, ACME_ADMIN);
    await done(expect, admin, P.DocumentTemplateUpdate, { id: template.id, body: print([c('heading', { text: 'A different agreement' }), c('signature', { signer: 'Client' })]) }, "changing the 'Service agreement' template");
    await done(expect, admin, C.ContactUpdate, { id: a.id, firstName: 'Adeline' }, "changing Ada's name");
    await settle(h);
    const after = await done(expect, rest(h, ACME_USER), P.DocumentPdf, { id: sent.id }, 'the signed PDF again');
    expect.equal([after.signed, after.pdfBase64 === before.pdfBase64], [true, true], 'the signed document keeps its exact bytes');
    expect.equal([sha(after.pdfBase64), after.sha256, (await read(h, expect, sent.id)).sha256], [completed.sha256, completed.sha256, completed.sha256], 'its stored hash still matches');
  },

  'payments.document.sign.ac3': async ({ h, expect }) => signBeforeTurn(h, expect),

  'payments.document.sign.ac4': async ({ h, expect }) => {
    const [a, b] = [await ada(h, expect), await bob(h, expect)];
    const sent = await sendIt(h, expect, (await documentFor(h, expect, await agreement(h, expect), [a, b])).id);
    const mark = h.fakes.email.sent.length;
    await done(expect, visitorOf(h), P.DocumentDecline, { token: tokenOf(linkOf(sent, a.id) ?? ''), reason: 'wrong dates' }, "Ada declining with the reason 'wrong dates'");
    await settle(h);
    const now = await read(h, expect, sent.id);
    expect.equal([now.status, recipientOf(now, a.id).status, recipientOf(now, a.id).declineReason], ['declined', 'declined', 'wrong dates'], 'the document is declined with her reason');
    expect.equal([recipientOf(now, b.id).status, mailTo(h, b.email, mark).length], ['waiting', 0], 'Bob is never asked to sign');
  },

  'payments.document.sign.ac5': async ({ h, expect }) => {
    const a = await ada(h, expect);
    const sent = await sendIt(h, expect, (await documentFor(h, expect, await agreement(h, expect), [a])).id);
    const assistant = h.assistant(ACME_USER, { subAccount: 'Acme' }).driver('mcp');
    const seen = await done(expect, assistant, P.DocumentGet, { id: sent.id }, 'the assistant reading the document');
    const token = tokenOf(linkOf(seen, a.id) ?? linkOf(sent, a.id) ?? '');
    const outcome = await call(assistant, P.DocumentSign, { token, signature: typed('Ada Lovelace') });
    expect.ok(!outcome.ok, `the assistant signing as Ada is refused, got ${code(outcome)}`);
    const staff = await call(rest(h, ACME_USER), P.DocumentSign, { token, signature: typed('Ada Lovelace') });
    expect.ok(!staff.ok, `no tool signs for her, staff's included, got ${code(staff)}`);
    const now = await read(h, expect, sent.id);
    expect.equal([now.status, recipientOf(now, a.id).status === 'signed'], ['sent', false], 'the document is unchanged');
  },

  'payments.document.sign.ac6': async ({ h, expect }) => {
    const a = await ada(h, expect);
    const made = await documentFor(h, expect, await agreement(h, expect), [a], true, { expiresOn: clockDay(h, 0) });
    const sent = await sendIt(h, expect, made.id);
    await h.clock.advance(26 * 3_600_000);
    const outcome = await call(visitorOf(h), P.DocumentSign, { token: tokenOf(linkOf(sent, a.id) ?? ''), signature: typed('Ada Lovelace') });
    mentions(expect, refused(expect, outcome, 'invalid_input', 'signing the day after its last day', 'token'), ['expired'], 'the page says the document has expired');
    expect.equal((await read(h, expect, made.id)).status, 'expired', 'nothing is signed');
  },

  'payments.document.pay.ac1': async ({ h, expect }) => {
    const a = await ada(h, expect);
    const sent = await sendIt(h, expect, (await documentFor(h, expect, await selling(h, expect, 'on-sign'), [a])).id);
    const signed = await done(expect, visitorOf(h), P.DocumentSign, { token: tokenOf(linkOf(sent, a.id) ?? ''), signature: typed('Ada Lovelace'), card: P.FAKE_CARD }, 'Ada signing and paying');
    expect.equal(signed.payment?.paid, true, 'her payment goes through');
    const completed = await once(h, expect, sent.id, (d) => d.status === 'completed', 'the document to complete');
    if (completed.invoiceId === null) throw new Error('the document links to no invoice');
    const invoice = await readInvoice(h, expect, completed.invoiceId);
    expect.equal(invoice.status, 'paid', 'its invoice is paid');
    expect.ok(invoice.lines.some((l) => /Starter kit/.test(JSON.stringify(l))), "the invoice is for 'Starter kit'");
    expect.equal(signed.payment?.payment?.invoiceId ?? null, completed.invoiceId, 'the document links to the invoice and its payment');
  },

  'payments.document.pay.ac2': async ({ h, expect }) => {
    const [a, b] = [await ada(h, expect), await bob(h, expect)];
    const sent = await sendIt(h, expect, (await documentFor(h, expect, await selling(h, expect, 'invoice-after'), [a, b])).id);
    await done(expect, visitorOf(h), P.DocumentSign, { token: tokenOf(linkOf(sent, a.id) ?? ''), signature: typed('Ada Lovelace') }, 'Ada signing');
    const turned = await once(h, expect, sent.id, (d) => linkOf(d, b.id) !== null, "Bob's link");
    const mark = h.fakes.email.sent.length;
    await done(expect, visitorOf(h), P.DocumentSign, { token: tokenOf(linkOf(turned, b.id) ?? ''), signature: typed('Bob') }, 'Bob signing last');
    const completed = await once(h, expect, sent.id, (d) => d.status === 'completed' && d.invoiceId !== null, 'the document to complete with its invoice');
    const invoice = await readInvoice(h, expect, completed.invoiceId ?? '');
    expect.equal(invoice.contactId, b.id, 'the invoice is made out to Bob');
    expect.ok(invoice.lines.some((l) => /Starter kit/.test(JSON.stringify(l))), "it has the document's products");
    expect.ok(invoice.sentAt !== null && mailTo(h, b.email, mark).some((m) => textOf(m).includes(invoice.payUrl) || textOf(m).includes(invoice.number)), 'it is sent to Bob');
  },

  'payments.document.pay.ac3': async ({ h, expect }) => {
    const a = await ada(h, expect);
    const sent = await sendIt(h, expect, (await documentFor(h, expect, await selling(h, expect, 'on-sign'), [a])).id);
    const token = tokenOf(linkOf(sent, a.id) ?? '');
    const declined = await done(expect, visitorOf(h), P.DocumentSign, { token, signature: typed('Ada Lovelace'), card: P.FAKE_CARD_DECLINED }, 'Ada signing with a card that is declined');
    expect.equal([declined.payment?.paid, recipientOf(declined, a.id).status, declined.status], [false, 'signed', 'awaiting-payment'], 'her signature is kept and the document waits for payment');
    const paid = await done(expect, visitorOf(h), P.DocumentSign, { token, signature: typed('Ada Lovelace'), card: P.FAKE_CARD }, 'Ada paying again from the same link');
    expect.equal(paid.payment?.paid, true, 'she can pay again from the same link');
    await once(h, expect, sent.id, (d) => d.status === 'completed', 'the document to complete once paid');
  },

  'payments.document.pay.ac4': async ({ h, expect }) => {
    const a = await ada(h, expect);
    const made = await documentFor(h, expect, await selling(h, expect, 'on-sign'), [a]);
    await funded(h, expect);
    const mark = h.fakes.email.sent.length;
    await withPaymentsRights(h, ['view', 'send'], async () => {
      forbidden(expect, await call(rest(h, 'Sam'), P.DocumentSend, { ids: [made.id], channels: ['email'] }), 'sending a document that would make an invoice without create in Payments');
    });
    await settle(h);
    expect.equal([mailTo(h, a.email, mark).length, (await read(h, expect, made.id)).status], [0, 'draft'], 'nothing is sent');
  },
} satisfies Bindings;
