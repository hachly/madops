// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import type { BindingFile, Bindings } from '../../tests/src/acceptance/types.ts';
import type { Harness } from '../../tests/src/boot.ts';
import type { Expect } from '../../tests/src/acceptance/types.ts';
import * as P from '../contracts/platform.ts';
import { B, bay, brandNamed, owner, ownEmailDomain, publishSending, removeSending, withBirchInBay, type Brand } from '../_support/brands.ts';
import { HARBOR_DIGITAL, accountScope, withoutRight } from '../_support/money.ts';
import { ADMIN, BIRCH_ADMIN, R, call, done, forbidden, refused, rest } from '../_support/steps.ts';

const MAIL = 'mail.bay.example';

async function bayOnMail<T>(h: Harness, expect: Expect, b: Brand, fn: () => Promise<T>): Promise<T> {
  publishSending(h, b, MAIL);
  await ownEmailDomain(h, expect, b.id, MAIL);
  try {
    const set = await done(expect, owner(h), B.EmailDomainSet, { brandId: b.id, domain: MAIL }, "making mail.bay.example Bay's email domain");
    expect.equal([set.email.domain, set.email.neutral], [MAIL, false], 'Bay sends from mail.bay.example');
    return await fn();
  } finally {
    removeSending(h, MAIL);
    const { rows } = await h.pools.migrator.query<{ id: string }>("SELECT id FROM activity_log WHERE action = 'brands.email-domain.set' AND undo_of IS NULL ORDER BY at DESC, id DESC LIMIT 1");
    const neutral = (await done(expect, owner(h), B.EmailDomainCheck, { brandId: b.id }, "reading Bay's email domain")).neutral;
    if (rows[0] && !neutral) await done(expect, owner(h), R.ActivityUndo, { entryId: rows[0].id }, "putting Bay's email back on the neutral domain");
  }
}

function sender(mail: { from: string; fromName?: string }): { name: string | null; address: string } {
  const inside = /^\s*"?([^"<]*?)"?\s*<([^>]+)>\s*$/.exec(mail.from);
  return { name: mail.fromName ?? (inside?.[1] || null), address: (inside?.[2] ?? mail.from).toLowerCase() };
}

function invitationTo(h: Harness, mark: number, to: string) {
  const found = h.fakes.email.sent.slice(mark).filter((m) => m.to.includes(to));
  if (found.length === 0) throw new Error(`no email went to ${to}`);
  return found[found.length - 1];
}

const invite = (email: string) => ({ email, role: { builtIn: 'user' as const } });

export const uses: BindingFile['uses'] = {
  'brands.email-domain.ac1': ['brands.create', 'brands.list', 'brands.domains.add', 'clients.update', 'users.invite'],
  'brands.email-domain.ac3': ['brands.create', 'brands.list', 'brands.domains.add', 'needs-attention.list'],
  'brands.email-domain.ac5': ['brands.create', 'brands.list', 'brands.domains.add', 'users.invite'],
  'brands.email-domain.ac2': ['brands.create', 'brands.list'],
  'brands.email-domain.ac4': ['brands.create', 'brands.list'],
};

const CHECKS = ['spf', 'dkim', 'dmarc', 'return path', 'return-path'];

export default {
  'brands.email-domain.ac1': async ({ h, expect }) => {
    await withBirchInBay(h, expect, (b) =>
      bayOnMail(h, expect, b, async () => {
        const mark = h.fakes.email.sent.length;
        await done(expect, rest(h, BIRCH_ADMIN, 'Birch'), P.UsersInvite, invite(`pat-${Date.now().toString(36)}@example.com`), 'the Admin of Birch inviting pat');
        const sent = h.fakes.email.sent.slice(mark).at(-1);
        if (!sent) throw new Error('no invitation email went out');
        const from = sender(sent);
        expect.ok(from.address.endsWith(`@${MAIL}`), `the invitation comes from mail.bay.example: ${sent.from}`);
        expect.equal(from.name, 'Bay', "under Bay's name");
      }),
    );
  },
  'brands.email-domain.ac3': async ({ h, expect }) => {
    const b = await bay(h, expect);
    await bayOnMail(h, expect, b, async () => {
      removeSending(h, MAIL);
      await h.clock.advance(24 * 3_600_000 + 60_000);
      const check = await done(expect, owner(h), B.EmailDomainCheck, { brandId: b.id }, "reading Bay's email domain");
      expect.ok(check.neutral && check.domain !== MAIL, `Bay's email falls back to the neutral domain: ${JSON.stringify(check)}`);
      expect.equal((await brandNamed(h, expect, 'Bay'))?.email.fromName, 'Bay', "under Bay's name");
      const items = (await done(expect, accountScope(h), P.NeedsAttentionList, { wholeAccount: true }, "reading Harbor's Needs attention")).items;
      expect.ok(items.some((item) => `${item.title} ${item.detail}`.includes(MAIL)), `Needs attention tells Harbor's admins what to fix: ${JSON.stringify(items.map((i) => i.title))}`);
    });
  },
  'brands.email-domain.ac5': async ({ h, expect }) => {
    const b = await bay(h, expect);
    await bayOnMail(h, expect, b, async () => {
      const mark = h.fakes.email.sent.length;
      const pat = `pat-${Date.now().toString(36)}@example.com`;
      await done(expect, rest(h, ADMIN, 'Acme'), P.UsersInvite, invite(pat), 'the Admin of Acme inviting pat');
      const sent = invitationTo(h, mark, pat);
      if (!sent) throw new Error('no invitation email went out');
      const from = sender(sent);
      expect.equal(from.name, HARBOR_DIGITAL, "the invitation comes under the name of 'Harbor Digital'");
      expect.ok(!from.address.endsWith(`@${MAIL}`), `never from Bay's domain: ${sent.from}`);
    });
  },
  'brands.email-domain.ac2': async ({ h, expect }) => {
    const b = await bay(h, expect);
    const message = refused(expect, await call(owner(h), B.EmailDomainSet, { brandId: b.id, domain: 'mail.bay.example' }), 'invalid_input', "making mail.bay.example Bay's email domain", 'domain');
    expect.ok(CHECKS.some((c) => message.toLowerCase().includes(c)), `the error names the failed check: ${message}`);
    const after = await brandNamed(h, expect, 'Bay');
    expect.equal({ neutral: after?.email.neutral, fromName: after?.email.fromName }, { neutral: true, fromName: 'Bay' }, "Bay's email still comes from the neutral domain under Bay's name");
    expect.ok(after?.email.domain !== 'mail.bay.example' && !/mados|madops/i.test(after?.email.domain ?? ''), 'and the neutral domain shows nothing of ours');
  },
  'brands.email-domain.ac4': async ({ h, expect }) => {
    const b = await bay(h, expect);
    await withoutRight(h, 'brands', 'manage-settings', async () => {
      for (const d of h.as('Sam', { subAccount: null }).drivers) forbidden(expect, await call(d, B.EmailDomainSet, { brandId: b.id, domain: 'mail.bay.example' }), `over ${d.surface}`);
    });
    const check = await done(expect, owner(h), B.EmailDomainCheck, { brandId: b.id }, "reading Bay's email domain");
    expect.ok(check.domain !== 'mail.bay.example' && check.neutral, 'nothing changes');
  },
} satisfies Bindings;
