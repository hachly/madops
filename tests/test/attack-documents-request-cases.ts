// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { afterAll, beforeAll, describe, expect, it } from 'vitest';
import { acceptanceTemplate } from '../src/acceptance/index.ts';
import type { Harness } from '../src/index.ts';
import type { HarnessBrowser } from '../src/browser.ts';
import { bootPayments, payAccount, tokenOf, visitor } from './attack-payments.ts';
import { ok, prose, typed, withRole } from './attack-documents-fields.ts';
import { STAFF_ACTIONS } from './attack-records.ts';
import {
  SLOW,
  WAIT,
  buttons,
  docsOf,
  docsOnce,
  focused,
  getDoc,
  inside,
  internalTree,
  retainerTree,
  mailsTo,
  openEditor,
  openPage,
  openRequest,
  optionsFor,
  owner,
  person,
  pick,
  roleRow,
  settle,
  shot,
  sideways,
  sleep,
  template,
  words,
  type DocOut,
  type Locator,
  type Page,
  type Size,
} from './attack-documents-request.ts';

export function requestCases(size: Size, tag: string): void {
  let h: Harness;
  let browser: HarnessBrowser;
  let n = 0;
  beforeAll(async () => {
    h = await bootPayments({ engine: true, template: await acceptanceTemplate() });
    await payAccount(h, 'Acme');
    browser = await h.browser();
  }, 10 * 60_000);
  afterAll(async () => {
    await h?.close();
  });

  const title = (what: string) => `${what} ${tag} ${++n}`;

  const sendAndClose = async (panel: Locator) => {
    await panel.getByTestId('document-send-now').click({ timeout: SLOW });
    return panel.waitFor({ state: 'hidden', timeout: SLOW }).then(
      () => true,
      () => false,
    );
  };

  describe(`the Request signature panel at ${size.width}px`, () => {
    it('regression: on a Client and Business template the Business is your team signing in the app, the Client row picks Ada with her name and email shown, and Send makes one document for Ada as Client with the business signing, emailed to her alone', async () => {
      const tp = await template(h, title('Website retainer'));
      const ada = await person(h, 'Ada', 'Okafor');
      const { page, panel } = await openRequest(browser, size, tp.id);
      const business = panel.getByTestId('request-business');
      const businessWords = await words(business);
      const clientRow = roleRow(panel, 'Client');
      const clientChip = await words(clientRow.getByTestId('role-chip'));
      const rolesShown = await panel.getByTestId('request-role').evaluateAll((els) => els.map((el) => (el as unknown as { getAttribute(n: string): string | null }).getAttribute('data-role')));
      const picked = await pick(page, clientRow, ada.name);
      await clientRow.getByText(ada.email ?? '').first().waitFor({ state: 'visible', timeout: WAIT }).catch(() => undefined);
      const clientWords = await words(clientRow);
      const sendPrimary = (await panel.getByTestId('document-send-now').getAttribute('class'))?.includes('primary') ?? false;
      const sendReach = await inside(panel.getByTestId('document-send-now'), size);
      const wide = await sideways(page);
      await shot(page, `${tag}-client-business`);
      const mark = h.fakes.email.sent.length;
      const closed = await sendAndClose(panel);
      const ids = await docsOnce(h, tp.id, 1);
      await settle(h);
      const doc = ids[0] ? await getDoc(h, ids[0]) : null;
      const seen = { businessWords, clientChip, rolesShown, picked, clientWords, sendPrimary, sendReach, wide, closed, ids, doc };
      expect(
        {
          businessYourTeam: /your team/i.test(businessWords),
          sendInstead: /send it to a contact instead/i.test(businessWords),
          rolesShown,
          clientChip,
          picked,
          nameAndEmail: clientWords.includes(ada.name) && clientWords.includes(ada.email ?? '?'),
          sendPrimary,
          sendReach,
          noSideways: wide <= 0,
          closed,
          documents: ids.length,
          status: doc?.status,
          recipients: doc?.recipients.map((r) => ({ contactId: r.contactId, role: r.role, as: r.as, order: r.order })),
          business: doc?.business?.role,
          mailedAda: mailsTo(h, ada.email, mark).length > 0,
        },
        JSON.stringify(seen),
      ).toEqual({
        businessYourTeam: true,
        sendInstead: true,
        rolesShown: ['Client'],
        clientChip: 'Client',
        picked: true,
        nameAndEmail: true,
        sendPrimary: true,
        sendReach: true,
        noSideways: true,
        closed: true,
        documents: 1,
        status: 'sent',
        recipients: [{ contactId: ada.id, role: 'signer', as: 'Client', order: null }],
        business: 'Business',
        mailedAda: true,
      });
    }, 5 * 60_000);

    it('regression: "Send it to a Contact instead" gives the Business a row, Sign in order numbers the rows, and moving Business up sends to Bob first (order 0) with Ada waiting her turn (order 1)', async () => {
      const tp = await template(h, title('Website retainer'));
      const ada = await person(h, 'Ada', 'Mensah');
      const bob = await person(h, 'Bob', 'Lindqvist');
      const { page, panel } = await openRequest(browser, size, tp.id);
      const switchBefore = await panel.getByTestId('document-in-order').count();
      await panel.getByTestId('request-business-contact').click({ timeout: WAIT });
      const businessRow = roleRow(panel, 'Business');
      await businessRow.waitFor({ state: 'visible', timeout: WAIT });
      const pickedAda = await pick(page, roleRow(panel, 'Client'), ada.name);
      const pickedBob = await pick(page, businessRow, bob.name);
      await panel.getByTestId('document-in-order').click({ timeout: WAIT });
      await businessRow.getByTestId('request-move-up').click({ timeout: WAIT });
      await sleep(200);
      const order = await panel.getByTestId('request-role').evaluateAll((els) => els.map((el) => (el as unknown as { getAttribute(n: string): string | null }).getAttribute('data-role')));
      const firstRowWords = await words(panel.getByTestId('request-role').first());
      await shot(page, `${tag}-in-order`);
      const mark = h.fakes.email.sent.length;
      const closed = await sendAndClose(panel);
      const ids = await docsOnce(h, tp.id, 1);
      await settle(h);
      const doc = ids[0] ? await getDoc(h, ids[0]) : null;
      const of = (id: string) => doc?.recipients.find((r) => r.contactId === id);
      const seen = { switchBefore, pickedAda, pickedBob, order, firstRowWords, closed, ids, doc };
      expect(
        {
          switchHiddenWithOneSigner: switchBefore,
          picked: [pickedAda, pickedBob],
          order,
          numbered: /^1\b/.test(firstRowWords),
          closed,
          documents: ids.length,
          business: doc?.business ?? null,
          bob: { as: of(bob.id)?.as, order: of(bob.id)?.order, status: of(bob.id)?.status },
          ada: { as: of(ada.id)?.as, order: of(ada.id)?.order, status: of(ada.id)?.status },
          mailed: { bob: mailsTo(h, bob.email, mark).length > 0, ada: mailsTo(h, ada.email, mark).length },
        },
        JSON.stringify(seen),
      ).toEqual({
        switchHiddenWithOneSigner: 0,
        picked: [true, true],
        order: ['Business', 'Client'],
        numbered: true,
        closed: true,
        documents: 1,
        business: null,
        bob: { as: 'Business', order: 0, status: 'sent' },
        ada: { as: 'Client', order: 1, status: 'waiting' },
        mailed: { bob: true, ada: 0 },
      });
    }, 5 * 60_000);

    it('regression: "+ New Contact" makes Grace Hopper with her email in the Client row (contacts.create), shows her name and email there, and Send names her as the Client', async () => {
      const tp = await template(h, title('Website retainer'));
      const email = `grace.hopper.${tag}.${Date.now()}@example.com`;
      const { page, panel } = await openRequest(browser, size, tp.id);
      const clientRow = roleRow(panel, 'Client');
      await clientRow.getByTestId('request-new-contact').click({ timeout: WAIT });
      const form = clientRow.getByTestId('request-new-contact-form');
      await form.waitFor({ state: 'visible', timeout: WAIT });
      await form.getByTestId('new-contact-first').fill('Grace');
      await form.getByTestId('new-contact-last').fill('Hopper');
      await form.getByTestId('new-contact-email').fill(email);
      await form.getByTestId('new-contact-add').click();
      const formGone = await form.waitFor({ state: 'hidden', timeout: WAIT }).then(
        () => true,
        () => false,
      );
      await clientRow.getByText(email).first().waitFor({ state: 'visible', timeout: WAIT }).catch(() => undefined);
      const rowWords = await words(clientRow);
      await shot(page, `${tag}-new-contact`);
      const closed = await sendAndClose(panel);
      const ids = await docsOnce(h, tp.id, 1);
      const doc = ids[0] ? await getDoc(h, ids[0]) : null;
      const client = doc?.recipients.find((r) => r.as === 'Client');
      const contact = client ? ok<{ email: string | null; firstName: string | null; lastName: string | null }>(await owner(h).call('contacts.get', { id: client.contactId }), 'reading the new Contact') : null;
      const seen = { formGone, rowWords, closed, ids, doc, contact };
      expect(
        {
          formGone,
          shown: rowWords.includes('Grace Hopper') && rowWords.includes(email),
          closed,
          documents: ids.length,
          contact: contact ? { first: contact.firstName, last: contact.lastName, email: contact.email } : null,
          recipients: doc?.recipients.length,
        },
        JSON.stringify(seen),
      ).toEqual({ formGone: true, shown: true, closed: true, documents: 1, contact: { first: 'Grace', last: 'Hopper', email }, recipients: 1 });
    }, 5 * 60_000);

    it('regression: "Add someone who gets a copy" adds Carol as a viewer with no role, who gets her link at once by email beside Ada', async () => {
      const tp = await template(h, title('Website retainer'));
      const ada = await person(h, 'Ada', 'Ferreira');
      const carol = await person(h, 'Carol', 'Nakamura');
      const { page, panel } = await openRequest(browser, size, tp.id);
      await pick(page, roleRow(panel, 'Client'), ada.name);
      await panel.getByTestId('document-add-copy').click({ timeout: WAIT });
      const copyRow = panel.getByTestId('request-copy').first();
      await copyRow.waitFor({ state: 'visible', timeout: WAIT });
      const pickedCarol = await pick(page, copyRow, carol.name);
      const mark = h.fakes.email.sent.length;
      const closed = await sendAndClose(panel);
      const ids = await docsOnce(h, tp.id, 1);
      await settle(h);
      const doc = ids[0] ? await getDoc(h, ids[0]) : null;
      const c = doc?.recipients.find((r) => r.contactId === carol.id);
      const seen = { pickedCarol, closed, ids, doc };
      expect(
        { pickedCarol, closed, documents: ids.length, carol: c ? { role: c.role, as: c.as, status: c.status } : null, mailedCarol: mailsTo(h, carol.email, mark).length > 0, recipients: doc?.recipients.length },
        JSON.stringify(seen),
      ).toEqual({ pickedCarol: true, closed: true, documents: 1, carol: { role: 'viewer', as: null, status: 'sent' }, mailedCarol: true, recipients: 2 });
    }, 5 * 60_000);

    const copyLabel = async () => {
      const tp = await template(h, title('Website retainer'));
      const { page, panel } = await openRequest(browser, size, tp.id);
      await panel.getByTestId('document-add-copy').click({ timeout: WAIT });
      const copyRow = panel.getByTestId('request-copy').first();
      await copyRow.waitFor({ state: 'visible', timeout: WAIT });
      await copyRow.scrollIntoViewIfNeeded();
      await shot(page, `${tag}-copy-row`);
      const facts = await copyRow.evaluate((el) => {
        type El = { innerText: string; previousElementSibling: El | null; parentElement: El | null; getBoundingClientRect(): { top: number; bottom: number; height: number; width: number }; tagName: string };
        const row = el as unknown as El;
        const own = row.innerText.replace(/\s+/g, ' ').trim();
        let above = '';
        let gap = -1;
        let node: El | null = row;
        for (let i = 0; i < 4 && node && above === ''; i++) {
          let prev: El | null = node.previousElementSibling;
          while (prev && above === '') {
            const r = prev.getBoundingClientRect();
            const said = prev.innerText.replace(/\s+/g, ' ').trim();
            if (r.height > 0 && r.width > 0 && said !== '') {
              above = said;
              gap = row.getBoundingClientRect().top - r.bottom;
            }
            prev = prev.previousElementSibling;
          }
          node = node.parentElement;
        }
        return { own, above, gap: Math.round(gap) };
      });
      return { ...facts, ariaName: (await copyRow.locator('[data-slot="combobox-trigger"]').getAttribute('aria-label')) ?? '' };
    };

    it('regression: the copy row carries a visible label saying it gets a copy (a heading right above it, or words in the row)', async () => {
      const facts = await copyLabel();
      const said = (s: string) => /copy/i.test(s);
      expect({ labelled: said(facts.own) || (said(facts.above) && facts.gap >= 0 && facts.gap <= 48), aria: said(facts.ariaName) }, JSON.stringify(facts)).toEqual({ labelled: true, aria: true });
    }, 5 * 60_000);

    it('regression: Copy links makes the document and lists Ada with her own link, sends no email, and the document reads sent with her link', async () => {
      const tp = await template(h, title('Website retainer'));
      const ada = await person(h, 'Ada', 'Kowalczyk');
      const { page, panel } = await openRequest(browser, size, tp.id);
      await pick(page, roleRow(panel, 'Client'), ada.name);
      const mark = h.fakes.email.sent.length;
      await panel.getByTestId('document-get-links').click({ timeout: WAIT });
      const links = panel.getByTestId('document-links');
      const shown = await links.waitFor({ state: 'visible', timeout: WAIT }).then(
        () => true,
        () => false,
      );
      const rows = await panel.getByTestId('document-link').count();
      const linkWords = await words(links);
      await shot(page, `${tag}-copy-links`);
      const ids = await docsOnce(h, tp.id, 1);
      await settle(h);
      const doc = ids[0] ? await getDoc(h, ids[0]) : null;
      const r = doc?.recipients.find((x) => x.contactId === ada.id);
      await panel.getByTestId('document-links-done').click({ timeout: WAIT }).catch(() => undefined);
      const seen = { shown, rows, linkWords, ids, doc };
      expect(
        { shown, rows, namesAda: linkWords.includes(ada.name), documents: ids.length, status: doc?.status, hasLink: typeof r?.url === 'string' && r.url.startsWith('https://'), mailed: mailsTo(h, ada.email, mark).length },
        JSON.stringify(seen),
      ).toEqual({ shown: true, rows: 1, namesAda: true, documents: 1, status: 'sent', hasLink: true, mailed: 0 });
    }, 5 * 60_000);
  });

  describe(`what stops a send, at ${size.width}px: said at the row, the buttons never disabled, and no document made`, () => {
    it('regression: a role with no one says so at the Client row and moves focus there; Send, Copy links and Save draft stay enabled and make nothing', async () => {
      const tp = await template(h, title('Website retainer'));
      const { page, panel } = await openRequest(browser, size, tp.id);
      const before = await buttons(panel);
      await panel.getByTestId('document-send-now').click({ timeout: SLOW });
      const focusAtOnce = await focused(page);
      const clientRow = roleRow(panel, 'Client');
      const problem = clientRow.getByTestId('request-problem');
      await problem.waitFor({ state: 'visible', timeout: WAIT }).catch(() => undefined);
      const said = await words(problem);
      const focusLater = await focused(page);
      const focus = focusAtOnce !== '' ? focusAtOnce : focusLater;
      const pickerId = (await clientRow.locator('[data-slot="combobox-trigger"]').first().getAttribute('id')) ?? '';
      await panel.getByTestId('document-get-links').click({ timeout: WAIT });
      await panel.getByTestId('document-save').click({ timeout: WAIT });
      await sleep(1500);
      const after = await buttons(panel);
      await shot(page, `${tag}-no-one`);
      const ids = await docsOf(h, tp.id);
      expect({ before, after, said: /choose who fills client/i.test(said), focusOnRow: focus !== '' && focus === pickerId, documents: ids.length }, JSON.stringify({ said, focusAtOnce, focusLater, pickerId })).toEqual({
        before: { send: true, links: true, draft: true },
        after: { send: true, links: true, draft: true },
        said: true,
        focusOnRow: true,
        documents: 0,
      });
    }, 5 * 60_000);

    it('regression: the same Contact twice (Client and a copy) is said at the second row, and nothing is made', async () => {
      const tp = await template(h, title('Website retainer'));
      const ada = await person(h, 'Ada', 'Brennan');
      const { page, panel } = await openRequest(browser, size, tp.id);
      await pick(page, roleRow(panel, 'Client'), ada.name);
      await panel.getByTestId('document-add-copy').click({ timeout: WAIT });
      const copyRow = panel.getByTestId('request-copy').first();
      await pick(page, copyRow, ada.name);
      const before = await buttons(panel);
      await panel.getByTestId('document-send-now').click({ timeout: SLOW });
      const problem = copyRow.getByTestId('request-problem');
      await problem.waitFor({ state: 'visible', timeout: WAIT }).catch(() => undefined);
      const said = await words(problem);
      const clientProblem = await roleRow(panel, 'Client').getByTestId('request-problem').count();
      await sleep(1000);
      await shot(page, `${tag}-twice`);
      const ids = await docsOf(h, tp.id);
      expect({ before, said: /already in another row/i.test(said), clientProblem, documents: ids.length }, JSON.stringify({ said })).toEqual({
        before: { send: true, links: true, draft: true },
        said: true,
        clientProblem: 0,
        documents: 0,
      });
    }, 5 * 60_000);

    it('regression: a template only the Business fills has nobody signing, which Send says, making nothing', async () => {
      const tp = await template(h, title('Studio purchase approval'), internalTree());
      const { page, panel } = await openRequest(browser, size, tp.id);
      const before = await buttons(panel);
      const rows = await panel.getByTestId('request-role').count();
      await panel.getByTestId('document-send-now').click({ timeout: SLOW });
      const told = panel.getByText(/at least one person who signs or approves/i);
      const shown = await told.waitFor({ state: 'visible', timeout: WAIT }).then(
        () => true,
        () => false,
      );
      await sleep(1000);
      await shot(page, `${tag}-nobody-signs`);
      const ids = await docsOf(h, tp.id);
      expect({ before, rows, shown, documents: ids.length }).toEqual({ before: { send: true, links: true, draft: true }, rows: 0, shown: true, documents: 0 });
    }, 5 * 60_000);

    it("regression: a server refusal for one recipient (their role renamed since the panel opened) is said in the panel, the renamed role's row asks for someone, and nothing is made", async () => {
      const tp = await template(h, title('Website retainer'));
      const ada = await person(h, 'Ada', 'Lindgren');
      const { page, panel } = await openRequest(browser, size, tp.id);
      await pick(page, roleRow(panel, 'Client'), ada.name);
      const renamed = JSON.parse(JSON.stringify(prose(retainerTree())).replaceAll('"role":"Client"', '"role":"Customer"')) as unknown;
      const create = (url: URL) => url.pathname.endsWith('/api/payments/documents/create');
      await page.route(create, async route => {
        ok(await owner(h).call('payments.documents.templates.update', { id: tp.id, body: renamed }), 'rename the role while the document is being made');
        await route.continue();
      }, { times: 1 });
      const [refused] = await Promise.all([
        page.waitForResponse(response => create(new URL(response.url()))),
        panel.getByTestId('document-send-now').click({ timeout: SLOW }),
      ]);
      expect(refused.ok()).toBe(false);
      await panel.getByText(/not made/i).first().waitFor({ state: 'visible', timeout: SLOW });
      await roleRow(panel, 'Customer').getByTestId('request-problem').waitFor({ state: 'visible', timeout: WAIT });
      const panelWords = await words(panel);
      const customerProblem = await words(roleRow(panel, 'Customer').getByTestId('request-problem'));
      const after = await buttons(panel);
      await shot(page, `${tag}-server-refusal`);
      const ids = await docsOf(h, tp.id);
      const seen = { panelWords: panelWords.slice(0, 500), customerProblem };
      expect(
        { refusalShown: /not made/i.test(panelWords) && /no role "Client"/.test(panelWords), customerAsks: /choose who fills customer/i.test(customerProblem), buttons: after, documents: ids.length },
        JSON.stringify(seen),
      ).toEqual({ refusalShown: true, customerAsks: true, buttons: { send: true, links: true, draft: true }, documents: 0 });
    }, 5 * 60_000);

    it('regression: a Contact deleted after being picked is refused by the server and said in the panel, making nothing', async () => {
      const tp = await template(h, title('Website retainer'));
      const ada = await person(h, 'Ada', 'Moreau');
      const { page, panel } = await openRequest(browser, size, tp.id);
      await pick(page, roleRow(panel, 'Client'), ada.name);
      ok(await owner(h).call('contacts.delete', { id: ada.id }), 'deleting Ada');
      await panel.getByTestId('document-send-now').click({ timeout: SLOW });
      await sleep(2000);
      const rowProblem = await words(roleRow(panel, 'Client').getByTestId('request-problem'));
      const panelWords = await words(panel);
      const stillOpen = await panel.isVisible();
      await shot(page, `${tag}-deleted-contact`);
      const ids = await docsOf(h, tp.id);
      expect({ stillOpen, refusalShown: rowProblem !== '' || /not made/i.test(panelWords), documents: ids.length }, JSON.stringify({ rowProblem, panelWords: panelWords.slice(0, 400) })).toEqual({
        stillOpen: true,
        refusalShown: true,
        documents: 0,
      });
    }, 5 * 60_000);

    it('regression: a Contact with no email is flagged at their row; Send makes one draft and says it was not sent; Send again makes no second; once their email is added Send sends that same draft', async () => {
      const tp = await template(h, title('Website retainer'));
      const lin = await person(h, 'Lin', 'Okonkwo', { email: false });
      const { page, panel } = await openRequest(browser, size, tp.id);
      const clientRow = roleRow(panel, 'Client');
      await pick(page, clientRow, lin.name);
      await clientRow.getByText(/no email on this contact/i).waitFor({ state: 'visible', timeout: WAIT }).catch(() => undefined);
      const flagged = /no email on this contact/i.test(await words(clientRow));
      const before = await buttons(panel);
      await panel.getByTestId('document-send-now').click({ timeout: SLOW });
      const notSent = panel.getByText(/saved as a draft, not sent/i);
      const noticeShown = await notSent.waitFor({ state: 'visible', timeout: SLOW }).then(
        () => true,
        () => false,
      );
      const first = await docsOnce(h, tp.id, 1);
      await panel.getByTestId('document-send-now').click({ timeout: SLOW });
      await sleep(300);
      await page.waitForFunction("!document.querySelector('[data-testid=\"document-send-now\"]')?.disabled", undefined, { timeout: SLOW });
      const second = await docsOf(h, tp.id);
      const email = `lin.okonkwo.${tag}.${Date.now()}@example.com`;
      ok(await owner(h).call('contacts.update', { id: lin.id, email }), 'adding Lin’s email');
      const mark = h.fakes.email.sent.length;
      const closed = await sendAndClose(panel);
      await settle(h);
      const third = await docsOf(h, tp.id);
      const doc = third[0] ? await getDoc(h, third[0]) : null;
      await shot(page, `${tag}-no-email`);
      expect(
        { flagged, before, noticeShown, afterFirst: first.length, afterSecond: second.length, closed, afterFix: third.length, same: third[0] === first[0], status: doc?.status, mailed: mailsTo(h, email, mark).length > 0 },
        JSON.stringify({ first, second, third, doc }),
      ).toEqual({ flagged: true, before: { send: true, links: true, draft: true }, noticeShown: true, afterFirst: 1, afterSecond: 1, closed: true, afterFix: 1, same: true, status: 'sent', mailed: true });
    }, 5 * 60_000);

    const refusedThenChanged = async () => {
      const tp = await template(h, title('Website retainer'));
      const lin = await person(h, 'Lin', 'Achterberg', { email: false });
      const ada = await person(h, 'Ada', 'Achterberg');
      const { page, panel } = await openRequest(browser, size, tp.id);
      const clientRow = roleRow(panel, 'Client');
      await pick(page, clientRow, lin.name);
      await panel.getByTestId('document-send-now').click({ timeout: SLOW });
      await panel.getByText(/saved as a draft, not sent/i).waitFor({ state: 'visible', timeout: SLOW }).catch(() => undefined);
      const first = await docsOnce(h, tp.id, 1);
      const pickedAda = await pick(page, clientRow, ada.name);
      const closed = await sendAndClose(panel);
      await sleep(1000);
      const after = await docsOf(h, tp.id);
      const docs = await Promise.all(after.map((id) => getDoc(h, id)));
      const sent = docs.filter((d: DocOut) => d.status === 'sent');
      const listed: { id: string; status: string }[] = [];
      let counts: Record<string, number> = {};
      let cursor: string | null = null;
      for (let i = 0; i < 40; i++) {
        const out: { documents: { id: string; status: string }[]; cursor: string | null; counts: Record<string, number> } = ok(await owner(h).call('payments.documents.list', cursor === null ? {} : { cursor }), 'listing documents');
        listed.push(...out.documents.map((d) => ({ id: d.id, status: d.status })));
        counts = out.counts;
        cursor = out.cursor;
        if (cursor === null) break;
      }
      const refusedId = first[0] ?? '';
      return {
        refusedListed: listed.some((d) => d.id === refusedId),
        countsMatch: Object.values(counts).reduce((a, b) => a + b, 0) === listed.length && (counts['draft'] ?? 0) === listed.filter((d) => d.status === 'draft').length,
        first: first.length,
        pickedAda,
        closed,
        documents: after.length,
        sentToAda: sent.length === 1 && sent[0]?.recipients.map((r) => r.contactId).join() === ada.id,
        docs: docs.map((d: DocOut) => ({ id: d.id, status: d.status, recipients: d.recipients.map((r) => r.contactId) })),
      };
    };

    it('regression (guard): after a send refused for a Contact with no email, picking another Contact and sending sends one document to them', async () => {
      const facts = await refusedThenChanged();
      expect({ first: facts.first, pickedAda: facts.pickedAda, closed: facts.closed, sentToAda: facts.sentToAda }, JSON.stringify(facts)).toEqual({ first: 1, pickedAda: true, closed: true, sentToAda: true });
    }, 5 * 60_000);

    it('regression: a send refused after its draft was made, then a row changed and sent, leaves one document, sent to the changed recipient; the refused draft is undone, in no list and no count', async () => {
      const facts = await refusedThenChanged();
      expect({ documents: facts.documents, sentToAda: facts.sentToAda, refusedListed: facts.refusedListed, countsMatch: facts.countsMatch }, JSON.stringify(facts)).toEqual({ documents: 1, sentToAda: true, refusedListed: false, countsMatch: true });
    }, 5 * 60_000);
  });

  describe(`the document panel at ${size.width}px`, () => {
    const openDetail = async (page: Page, docTitle: string): Promise<Locator> => {
      const row = page.locator(`[data-testid="document-row"][data-title="${docTitle}"]`).first();
      await row.waitFor({ state: 'visible', timeout: WAIT });
      await row.click();
      const detail = page.getByTestId('document-detail');
      await detail.waitFor({ state: 'visible', timeout: WAIT });
      await detail.getByTestId('detail-recipient').first().waitFor({ state: 'visible', timeout: WAIT });
      return detail;
    };
    const steps = (card: Locator) =>
      card.locator('[data-testid="detail-timeline"] [data-step]').evaluateAll((els) =>
        els.map((el) => {
          const e = el as unknown as { getAttribute(n: string): string | null };
          return `${e.getAttribute('data-step')}:${e.getAttribute('data-done')}`;
        }),
      );

    it('regression: waiting for the Client with Remind, Copy link and Withdraw; Remind counts on her card; once she opens and signs on her link the panel waits for the Business and her card reads Sent, Opened, Signed', async () => {
      const tp = await template(h, title('Website retainer'));
      const ada = await person(h, 'Ada', 'Achebe');
      const made = ok<{ id: string; title: string }>(await owner(h).call('payments.documents.create', { templateId: tp.id, recipients: [{ contactId: ada.id, as: 'Client' }], businessRole: 'Business' }), 'making the document');
      const sent = ok<{ documents: DocOut[] }>(await owner(h).call('payments.documents.send', { ids: [made.id], channels: ['email'] }), 'sending it').documents[0];
      const url = sent?.recipients.find((r) => r.contactId === ada.id)?.url ?? '';
      await settle(h);
      const page = await openPage(browser, size, 'payments?type=documents');
      let detail = await openDetail(page, made.title);
      const waiting = detail.getByTestId('detail-waiting');
      const waitingBefore = await words(waiting);
      const actionsBefore = { remind: await waiting.getByTestId('detail-remind').count(), copy: await waiting.getByTestId('detail-waiting-copy').count(), withdraw: await waiting.getByTestId('detail-withdraw').count() };
      const card = detail.getByTestId('detail-recipient').first();
      const cardBefore = await words(card);
      const stepsBefore = await steps(card);
      const wide = await sideways(page);
      await shot(page, `${tag}-detail-waiting`);
      await waiting.getByTestId('detail-remind').click({ timeout: WAIT });
      await settle(h);
      await sleep(1000);
      const token = tokenOf(url);
      ok(await visitor(h).call('payments.documents.open', { token }), 'Ada opening her link');
      ok(await visitor(h).call('payments.documents.sign', { token, signature: typed('Ada Achebe') }), 'Ada signing');
      await settle(h);
      const live = await detail.getByText(/waiting for business/i).waitFor({ state: 'visible', timeout: 8000 }).then(
        () => true,
        () => false,
      );
      await page.keyboard.press('Escape');
      await detail.waitFor({ state: 'hidden', timeout: WAIT }).catch(() => undefined);
      detail = await openDetail(page, made.title);
      await detail.getByText(/waiting for business/i).waitFor({ state: 'visible', timeout: SLOW }).catch(() => undefined);
      const waitingAfter = await words(detail.getByTestId('detail-waiting'));
      const remindAfter = await detail.getByTestId('detail-remind').count();
      const cardAfter = detail.getByTestId('detail-recipient').first();
      const cardWordsAfter = await words(cardAfter);
      const stepsAfter = await steps(cardAfter);
      await shot(page, `${tag}-detail-signed`);
      const doc = await getDoc(h, made.id);
      const seen = { waitingBefore, actionsBefore, cardBefore, stepsBefore, wide, live, waitingAfter, remindAfter, cardWordsAfter, stepsAfter, status: doc.status };
      expect(
        {
          waitingBefore: /waiting for client/i.test(waitingBefore),
          actionsBefore,
          chipAndName: cardBefore.includes('Client') && cardBefore.includes(ada.name),
          stepsBefore,
          noSideways: wide <= 0,
          waitingAfter: /waiting for business/i.test(waitingAfter),
          remindAfter,
          remindedOnce: /reminded once/i.test(cardWordsAfter),
          stepsAfter,
          signedWords: /sent/i.test(cardWordsAfter) && /opened/i.test(cardWordsAfter) && /signed/i.test(cardWordsAfter),
          status: doc.status,
        },
        JSON.stringify(seen),
      ).toEqual({
        waitingBefore: true,
        actionsBefore: { remind: 1, copy: 1, withdraw: 1 },
        chipAndName: true,
        stepsBefore: ['sent:true', 'viewed:false', 'done:false'],
        noSideways: true,
        waitingAfter: true,
        remindAfter: 0,
        remindedOnce: true,
        stepsAfter: ['sent:true', 'viewed:true', 'done:true'],
        signedWords: true,
        status: 'sent',
      });
    }, 5 * 60_000);

    it('regression: a recipient who declines shows their reason on their card, and the timeline marks it declined', async () => {
      const tp = await template(h, title('Website retainer'));
      const ada = await person(h, 'Ada', 'Ivanova');
      const made = ok<{ id: string; title: string }>(await owner(h).call('payments.documents.create', { templateId: tp.id, recipients: [{ contactId: ada.id, as: 'Client' }], businessRole: 'Business' }), 'making the document');
      const sent = ok<{ documents: DocOut[] }>(await owner(h).call('payments.documents.send', { ids: [made.id], channels: ['email'] }), 'sending it').documents[0];
      const token = tokenOf(sent?.recipients.find((r) => r.contactId === ada.id)?.url ?? '');
      ok(await visitor(h).call('payments.documents.decline', { token, reason: 'The monthly fee is above our budget' }), 'Ada declining');
      await settle(h);
      const page = await openPage(browser, size, 'payments?type=documents');
      const detail = await openDetail(page, made.title);
      const card = detail.getByTestId('detail-recipient').first();
      const said = await words(card);
      const stepList = await steps(card);
      await shot(page, `${tag}-detail-declined`);
      expect({ reason: said.includes('The monthly fee is above our budget'), last: stepList.at(-1) }, said).toEqual({ reason: true, last: 'done:true' });
    }, 5 * 60_000);
  });

  describe(`the editor's roles at ${size.width}px`, () => {
    it('regression: the "Fields for" chips are in their roles\' colours, one click switches the palette to the Business colour, and the Roles panel flags a new role with no fields and leads back to its fields', async () => {
      const tp = await template(h, title('Website retainer'));
      const page = await openEditor(browser, size, tp.id);
      const chips = page.getByTestId('fields-for-role');
      await chips.first().waitFor({ state: 'visible', timeout: WAIT });
      const colourOf = (target: Locator) => target.evaluate((el) => (globalThis as unknown as { getComputedStyle(e: unknown): { backgroundColor: string } }).getComputedStyle(el).backgroundColor);
      const chip = (role: string) => page.locator(`[data-testid="fields-for-role"][data-role="${role}"]`);
      const palette = page.getByTestId('add-field-signature');
      const roles = await chips.evaluateAll((els) => els.map((el) => (el as unknown as { getAttribute(n: string): string | null }).getAttribute('data-role')));
      const pressedBefore = await chip('Client').getAttribute('aria-pressed');
      const clientColour = await colourOf(chip('Client'));
      const businessColour = await colourOf(chip('Business'));
      const paletteBefore = await colourOf(palette);
      await chip('Business').click();
      await sleep(200);
      const pressedAfter = { client: await chip('Client').getAttribute('aria-pressed'), business: await chip('Business').getAttribute('aria-pressed') };
      const paletteAfter = await colourOf(palette);
      await shot(page, `${tag}-chips`);
      await page.getByTestId('fields-for-add-role').click();
      await page.getByTestId('role-new').fill('Witness');
      await page.getByTestId('role-add').click();
      if ((await page.getByTestId('roles-list').count()) === 0) await page.getByRole('button', { name: 'Roles', exact: true }).click();
      const witness = page.locator('[data-testid="role-row"][data-role="Witness"]');
      await witness.waitFor({ state: 'visible', timeout: WAIT });
      const witnessFlag = await witness.getByTestId('role-no-fields').count();
      const witnessWords = await words(witness);
      const clientFields = await page.locator('[data-testid="role-row"][data-role="Client"]').getAttribute('data-fields');
      const clientFlag = await page.locator('[data-testid="role-row"][data-role="Client"]').getByTestId('role-no-fields').count();
      await shot(page, `${tag}-roles-panel`);
      await witness.getByRole('button', { name: /add fields for witness/i }).click();
      await chip('Witness').waitFor({ state: 'visible', timeout: WAIT }).catch(() => undefined);
      const witnessPressed = await chip('Witness').getAttribute('aria-pressed').catch(() => null);
      const seen = { roles, pressedBefore, clientColour, businessColour, paletteBefore, pressedAfter, paletteAfter, witnessFlag, witnessWords, clientFields, clientFlag, witnessPressed };
      expect(
        {
          roles,
          pressedBefore,
          coloursDiffer: clientColour !== businessColour,
          paletteWasClient: paletteBefore === clientColour,
          pressedAfter,
          paletteIsBusiness: paletteAfter === businessColour,
          witnessFlag,
          witnessSaysNoFields: /no fields/i.test(witnessWords),
          clientFields,
          clientFlag,
          witnessPressed,
        },
        JSON.stringify(seen),
      ).toEqual({
        roles: ['Client', 'Business'],
        pressedBefore: 'true',
        coloursDiffer: true,
        paletteWasClient: true,
        pressedAfter: { client: 'false', business: 'true' },
        paletteIsBusiness: true,
        witnessFlag: 1,
        witnessSaysNoFields: true,
        clientFields: '2',
        clientFlag: 0,
        witnessPressed: 'true',
      });
    }, 5 * 60_000);
  });

  describe(`Roles at ${size.width}px`, () => {
    const noSendRight = async () => {
      const tp = await template(h, title('Website retainer'));
      return withRole(h, 'Sam', { rights: { contacts: ['view'], payments: ['view', 'create'] } }, async () => {
        const made = ok<{ id: string }>(await owner(h).call('payments.documents.create', { templateId: tp.id, recipients: [{ contactId: (await person(h, 'Ada', 'Quinn')).id, as: 'Client' }] }), 'a draft to try');
        const refused = await rest(h, 'Sam').call('payments.documents.send', { ids: [made.id], channels: ['link'] });
        const { page, panel } = await openRequest(browser, size, tp.id, 'Sam');
        await shot(page, `${tag}-no-send-right`);
        return {
          apiSendRefused: refused.ok ? 'ok' : refused.error.code,
          panelOpen: await panel.isVisible(),
          draft: await panel.getByTestId('document-save').count(),
          send: await panel.getByTestId('document-send-now').count(),
          links: await panel.getByTestId('document-get-links').count(),
        };
      });
    };

    it('regression (guard): Sam, who may view and create documents but not send them, is refused a send by the tools and still opens the panel with Save draft', async () => {
      const facts = await noSendRight();
      expect({ apiSendRefused: facts.apiSendRefused, panelOpen: facts.panelOpen, draft: facts.draft }, JSON.stringify(facts)).toEqual({ apiSendRefused: 'forbidden', panelOpen: true, draft: 1 });
    }, 5 * 60_000);

    it('regression: a Role without the send right sees Save draft alone in the Request signature panel, no Send and no Copy links', async () => {
      const facts = await noSendRight();
      expect({ send: facts.send, links: facts.links }, JSON.stringify(facts)).toEqual({ send: 0, links: 0 });
    }, 5 * 60_000);

    it('regression: Kim, who sees only her own Contacts, never finds or is shown a Contact of Sam’s in the panel, its picker or the calls behind them; the Owner, as a control, finds him', async () => {
      const tp = await template(h, title('Website retainer'));
      const kimId = h.world.user('Kim').id;
      const samId = h.world.user('Sam').id;
      const margaret = await person(h, 'Margaret', 'Okeke', { ownerId: kimId });
      const hidden = await person(h, 'Dorothy', 'Vasquez', { ownerId: samId });
      const rights = { contacts: STAFF_ACTIONS, companies: STAFF_ACTIONS, opportunities: STAFF_ACTIONS, payments: ['view', 'create', 'send'] as const };
      const asOwner = await openRequest(browser, size, tp.id);
      const ownerFinds = await optionsFor(asOwner.page, roleRow(asOwner.panel, 'Client'), 'Dorothy');
      const facts = await withRole(h, 'Kim', { rights, onlyAssigned: true }, async () => {
        const bodies: string[] = [];
        const { page, panel } = await openRequest(browser, size, tp.id, 'Kim');
        page.on('response', (response) => {
          if (response.url().includes('/api/')) void response.text().then((t) => bodies.push(t), () => undefined);
        });
        const clientRow = roleRow(panel, 'Client');
        const byName = await optionsFor(page, clientRow, 'Dorothy');
        const byEmail = await optionsFor(page, clientRow, hidden.email ?? '');
        const everyone = await optionsFor(page, clientRow, '');
        const pickedMargaret = await pick(page, clientRow, margaret.name);
        await panel.getByTestId('document-add-copy').click({ timeout: WAIT });
        const copyOptions = await optionsFor(page, panel.getByTestId('request-copy').first(), 'Vasquez');
        const closed = await sendAndClose(panel);
        const list = await openPage(browser, size, 'payments?type=documents', 'Kim');
        list.on('response', (response) => {
          if (response.url().includes('/api/')) void response.text().then((t) => bodies.push(t), () => undefined);
        });
        await list.getByTestId('documents-table').waitFor({ state: 'visible', timeout: WAIT }).catch(() => undefined);
        await sleep(1500);
        const screens = (await page.content()) + (await list.content());
        const leaks = [hidden.name, hidden.email ?? '', hidden.id, 'Vasquez'].filter((s) => s !== '' && (screens.includes(s) || bodies.some((b) => b.includes(s))));
        return { byName, byEmail, everyoneHasDorothy: everyone.some((w) => w.includes('Dorothy')), everyoneHasMargaret: everyone.some((w) => w.includes('Margaret')), pickedMargaret, copyOptions, closed, leaks, calls: bodies.length };
      });
      const ids = await docsOnce(h, tp.id, 1);
      const doc = ids[0] ? await getDoc(h, ids[0]) : null;
      expect(
        {
          ownerFinds: ownerFinds.some((w) => w.includes('Dorothy Vasquez')),
          byName: facts.byName.filter((w) => w.includes('Dorothy')),
          byEmail: facts.byEmail.filter((w) => w.includes('Dorothy')),
          everyoneHasDorothy: facts.everyoneHasDorothy,
          everyoneHasMargaret: facts.everyoneHasMargaret,
          pickedMargaret: facts.pickedMargaret,
          copyOptions: facts.copyOptions.filter((w) => w.includes('Vasquez')),
          closed: facts.closed,
          leaks: facts.leaks,
          recipients: doc?.recipients.map((r) => r.contactId),
        },
        JSON.stringify({ ownerFinds, ...facts }),
      ).toEqual({
        ownerFinds: true,
        byName: [],
        byEmail: [],
        everyoneHasDorothy: false,
        everyoneHasMargaret: true,
        pickedMargaret: true,
        copyOptions: [],
        closed: true,
        leaks: [],
        recipients: [margaret.id],
      });
    }, 5 * 60_000);
  });

}

function rest(h: Harness, who: string) {
  return h.as(who, { subAccount: 'Acme' }).driver('rest');
}
