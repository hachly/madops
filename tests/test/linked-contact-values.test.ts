// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { expect, it } from 'vitest';
import { download } from './attack-contacts.ts';
import { opportunity, pipeline } from './attack-opportunities.ts';
import { asRole, bootRecords, code, ok, rest, STAFF_ACTIONS } from './attack-records.ts';

it("shows the linked Contact's score, local birthday and assignments in the list and CSV under the same field permissions", async () => {
  const h = await bootRecords();
  try {
    const admin = rest(h);
    const ownerId = h.world.user('Kim').id;
    const follower = h.world.user('Sam').id;
    const dateOfBirth = '1995-09-28';
    const contact = ok<{ id: string; createdAt: string; engagementScore: number }>(
      await admin.call('contacts.create', { firstName: 'Jo', dateOfBirth, ownerId }),
      'add the linked Contact',
    );
    ok(await admin.call('records.followers.add', { recordId: contact.id, userIds: [follower] }), 'add a follower');
    const deal = await opportunity(h, await pipeline(h), { contactId: contact.id });
    const columns = ['engagementScore', 'dateOfBirth', 'ownerId', 'followerIds', 'createdAt'].map((key) => `linked.contact.${key}`);
    const selection = { ids: [deal.id] };
    const list = ok<{ opportunities: { id: string; fields: Record<string, unknown> }[] }>(
      await admin.call('opportunities.list', { columns }),
      'list the linked values',
    );
    const row = list.opportunities.find((d) => d.id === deal.id);
    expect(columns.map((key) => row?.fields[key])).toEqual([[contact.engagementScore], [dateOfBirth], [ownerId], [[follower]], [contact.createdAt]]);
    const file = ok<{ fileId: string }>(await admin.call('opportunities.export.start', { columns, selection }), 'export the linked values');
    expect(await download(h, admin, file.fileId)).toBe(`${columns.join(',')}\n${contact.engagementScore},${dateOfBirth},${ownerId},${follower},${contact.createdAt}\n`);
    await asRole(h, 'Kim', { rights: { contacts: STAFF_ACTIONS, opportunities: STAFF_ACTIONS }, hiddenFields: ['dateOfBirth'] }, async () => {
      const kim = rest(h, 'Kim');
      expect(code(await kim.call('opportunities.list', { columns }))).toBe('invalid_input');
      expect(code(await kim.call('opportunities.export.start', { selection, columns }))).toBe('invalid_input');
    });
  } finally {
    await h.close();
  }
});
