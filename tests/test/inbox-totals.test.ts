// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { expect, it } from 'vitest';
import type { Driver } from '../src/index.ts';
import { asAssigned, bootConversations, code, connectNumber, contact, ok, rest, textIn } from './attack-conversations.ts';

it('shows the same whole-inbox counts without the messages or saved views, within each Role’s reach', async () => {
  const h = await bootConversations();
  try {
    const { number } = await connectNumber(h, 'Acme');
    const kim = h.world.user('Kim').id;
    const hidden = await contact(h);
    const visible = await contact(h, { ownerId: kim });
    await textIn(h, hidden.phone ?? '', number, 'Also waiting');
    await textIn(h, visible.phone ?? '', number, 'Waiting');
    const owner = rest(h);
    ok(await owner.call('conversations.views.save', { name: 'New texts', filter: { unread: true, channel: 'sms' } }), 'save a view');

    async function compare(driver: Driver) {
      const { count, unreadTotal } = ok<{ count: number; unreadTotal: number }>(await driver.call('conversations.list', { limit: 1 }), 'first page');
      const badge = ok(await driver.call('conversations.list', { limit: 1, totalsOnly: true }), 'inbox badge');
      expect(badge).toEqual({ count, unreadTotal, conversations: [], views: [], cursor: null });
      return unreadTotal;
    }

    const all = await compare(owner);
    await asAssigned(h, 'Kim', async () => {
      const mine = await compare(rest(h, 'Kim'));
      expect(mine).toBeGreaterThan(0);
      expect(mine).toBeLessThan(all);
    });
    for (const input of [{ filter: { unread: false } }, { sort: 'waiting' }, { cursor: '0' }, { trash: true }, { viewId: hidden.id }]) {
      expect(code(await owner.call('conversations.list', { ...input, totalsOnly: true }))).toBe('invalid_input');
    }
  } finally {
    await h.close();
  }
});
