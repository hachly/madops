// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { expect, it } from 'vitest';
import { acceptanceTemplate } from '../src/acceptance/index.ts';
import { bootPayments, payAccount } from './attack-payments.ts';
import { withRole } from './attack-documents-fields.ts';
import { SLOW, WAIT, docsOf, getDoc, mailsTo, openRequest, person, pick, roleRow, settle, template } from './attack-documents-request.ts';

it('a sender without Contacts edit can correct the recipient after email delivery was refused', async () => {
  const h = await bootPayments({ engine: true, template: await acceptanceTemplate() });
  try {
    await payAccount(h, 'Acme');
    const browser = await h.browser();
    const tp = await template(h, 'Retainer retry');
    const lin = await person(h, 'Lin', 'Achterberg', { email: false });
    const ada = await person(h, 'Ada', 'Achterberg');
    await withRole(h, 'Sam', { rights: { contacts: ['view'], payments: ['view', 'create', 'send'], conversations: ['view', 'send'] } }, async () => {
      const { page, panel } = await openRequest(browser, { width: 1280, height: 800 }, tp.id, 'Sam');
      const row = roleRow(panel, 'Client');
      const send = panel.getByTestId('document-send-now');
      const undo: number[] = [];
      page.on('response', (response) => {
        if (new URL(response.url()).pathname === '/api/activity-log/undo') undo.push(response.status());
      });
      expect(await pick(page, row, lin.name)).toBe(true);
      await send.click({ timeout: SLOW });
      await panel.getByText(/saved as a draft, not sent/i).waitFor({ state: 'visible', timeout: SLOW });
      const first = await docsOf(h, tp.id);
      expect(first).toHaveLength(1);
      const mark = h.fakes.email.sent.length;
      expect(await pick(page, row, ada.name)).toBe(true);
      await send.click({ timeout: SLOW });
      const closed = await panel.waitFor({ state: 'hidden', timeout: WAIT }).then(() => true, () => false);
      await settle(h);
      const docs = await Promise.all((await docsOf(h, tp.id)).map((id) => getDoc(h, id)));
      const observed = {
        closed,
        undoDenied: undo.includes(403),
        drafts: docs.filter((doc) => doc.status === 'draft').map((doc) => doc.id),
        sentTo: docs.filter((doc) => doc.status === 'sent').flatMap((doc) => doc.recipients.map((r) => r.contactId)),
        mailed: mailsTo(h, ada.email, mark).length,
      };
      expect(observed, JSON.stringify({ undo, observed })).toEqual({ closed: true, undoDenied: true, drafts: first, sentTo: [ada.id], mailed: 1 });
    });
  } finally {
    await h.close();
  }
}, 10 * 60_000);
