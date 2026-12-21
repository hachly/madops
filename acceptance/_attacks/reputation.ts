// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import type { AttackChecks } from '../../tests/src/acceptance/attacks.ts';
import * as C from '../contracts/contacts.ts';
import { ADMIN, BIRCH_ADMIN, M, P, SAM, assistantOf, call, connectSite, done, ident, pageSlug, readyToAsk, requestSlug, rest, smsTo, visitor } from '../reputation/helpers.ts';
import { OWNER } from '../_support/steps.ts';
import { approve } from '../_support/steps.ts';

const checks: AttackChecks = {
  async "another Sub-account's page records no pick on Acme's request"({ h, expect }) {
    await readyToAsk(h, expect);
    await connectSite(h, expect);
    const birch = await connectSite(h, expect, { who: BIRCH_ADMIN, subAccount: 'Birch' });
    const c = await done(expect, rest(h, OWNER), C.ContactCreate, { firstName: 'Pickguest', phone: ident(h, '+12025550161') }, 'an Acme Contact');
    const sent = await done(expect, rest(h, SAM), M.RequestSend, { contactId: c.id, channel: 'sms' }, 'a review request to an Acme Contact');
    const link = sent.request?.link ?? '';
    const birchPage = await done(expect, rest(h, BIRCH_ADMIN, 'Birch'), M.PageGet, {}, "Birch's review page");
    const out = await done(expect, visitor(h, 'Birch'), M.PageClick, { page: birchPage.slug, request: requestSlug(link), sourceId: birch.source.id }, "picking on Birch's page with Acme's request");
    expect.equal(out.recorded, false, 'nothing is recorded');
    void pageSlug;
    const requests = await done(expect, rest(h, SAM), M.RequestList, { contactId: c.id }, "Acme's requests");
    expect.equal(requests.requests.find((r) => r.id === sent.request?.id)?.clickedAt ?? null, null, "Acme's request records no pick");
  },
  async 'Do Not Disturb holds a review request'({ h, expect }) {
    await readyToAsk(h, expect);
    const c = await done(expect, rest(h, OWNER), C.ContactCreate, { firstName: 'Quietguest', phone: ident(h, '+12025550162') }, 'an Acme Contact');
    await done(expect, rest(h, SAM), C.DndSet, { id: c.id, channels: ['sms'], on: true }, 'Do Not Disturb on texts');
    const mark = h.fakes.sms.sent.length;
    const sent = await done(expect, rest(h, SAM), M.RequestSend, { contactId: c.id, channel: 'sms' }, 'a review request');
    expect.equal(sent.status, 'blocked', 'the request is blocked');
    expect.equal(smsTo(h, mark, c.phone ?? '').length, 0, 'nothing reaches the Contact');
  },
  async "an agent's request held by the Send limit goes once approved, once"({ h, expect }) {
    await readyToAsk(h, expect);
    const c = await done(expect, rest(h, OWNER), C.ContactCreate, { firstName: 'Heldguest', phone: ident(h, '+12025550163') }, 'an Acme Contact');
    await done(expect, rest(h, ADMIN), P.SendLimitSet, { limit: 'on' }, "turning Acme's Send limit on");
    try {
      const { driver } = assistantOf(h);
      const input = { contactId: c.id, channel: 'sms' } as const;
      const held = await call(driver, M.RequestSend, input);
      expect.refused(held, 'approval_required', 'the request waits for a person');
      const id = held.ok ? '' : (held.error.approval?.id ?? '');
      await approve(h, expect, id);
      const mark = h.fakes.sms.sent.length;
      expect.done(await call(driver, M.RequestSend, input, { approvalId: id }), 'the assistant sending again with the approval');
      await call(driver, M.RequestSend, input, { approvalId: id });
      await new Promise((resolve) => setTimeout(resolve, 1_000));
      expect.equal(smsTo(h, mark, c.phone ?? '').length, 1, 'the Contact gets it once');
    } finally {
      await done(expect, rest(h, ADMIN), P.SendLimitSet, { limit: 'off' }, "turning Acme's Send limit off");
    }
  },
};

export default checks;
