// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { expect, it } from 'vitest';
import { contactId, emailOf, seedAcme } from '../scale/seed.ts';
import { contact, download } from './attack-contacts.ts';
import { asRole, bootRecords, ok, rest } from './attack-records.ts';

function word(value: string) {
  return { any: ['firstName', 'lastName', 'email', 'phone'].map((field) => ({ field, value, op: 'contains' })) };
}

it('counts each visible Contact once across names and secondary values, including the last page of common matches', async () => {
  const h = await bootRecords();
  try {
    const size = 1_200;
    await seedAcme(h, { contacts: size, companies: 2, valued: 0, linked: 0 });
    const admin = rest(h);
    const ownerId = h.world.user('Kim').id;
    const both = await contact(h, { firstName: '@Mail', lastName: '75%_off', email: 'both@mail.example', ownerId });
    const alternate = await contact(h, { email: 'main@example.com' });
    ok(await admin.call('contacts.update', { id: alternate.id, emails: [{ value: 'main@example.com' }, { value: 'other@mail.example' }] }), 'add a secondary email');
    ok(await admin.call('records.followers.add', { recordId: alternate.id, userIds: [ownerId] }), 'follow the Contact');
    const trashed = await contact(h, { email: 'removed@mail.example' });
    ok(await admin.call('contacts.delete', { id: trashed.id }), 'trash a matching Contact');

    const filter = word('@MaIL');
    type Page = { count: number; cursor?: string; contacts: { id: string }[] };
    const seen = new Set<string>();
    let cursor: string | undefined;
    do {
      const page: Page = ok(await admin.call('contacts.list', { filter, limit: 100, ...(cursor ? { cursor } : {}) }), 'page through the matches');
      expect(page.count).toBe(size + 2);
      for (const { id } of page.contacts) {
        expect(seen.has(id)).toBe(false);
        seen.add(id);
      }
      cursor = page.cursor;
    } while (cursor);
    expect(seen).toEqual(new Set([both.id, alternate.id, ...Array.from({ length: size }, (_, i) => contactId(i + 1))]));

    const file = ok<{ count: number; fileId: string }>(
      await admin.call('contacts.export.start', { selection: { filter }, columns: ['email'] }),
      'export all matching Contacts',
    );
    expect(file.count).toBe(seen.size);
    const csv = await download(h, admin, file.fileId);
    const emails = csv.trimEnd().split(/\r?\n/).slice(1);
    expect(emails).toHaveLength(seen.size);
    expect(new Set(emails)).toEqual(new Set(['both@mail.example', 'main@example.com', ...Array.from({ length: size }, (_, i) => emailOf(i + 1))]));

    const one = ok<Page>(await admin.call('contacts.list', { filter: { all: [filter, word('other@')] } }), 'combine common and rare words');
    expect(one.contacts.map((c) => c.id)).toEqual([alternate.id]);
    const many = ok<Page>(await admin.call('contacts.list', { filter: { all: [filter, word('1404')] } }), 'combine two common words');
    expect(many.count).toBe(size);
    for (const text of ['%', '%_', '75%_']) {
      const matches = ok<Page>(await admin.call('contacts.list', { filter: { all: [word(text), filter] } }), 'match literal punctuation');
      expect(matches.contacts.map((c) => c.id)).toEqual([both.id]);
    }
    await asRole(h, 'Kim', { onlyAssigned: true }, async () => {
      const kim = rest(h, 'Kim');
      for (const text of ['@', '@m', '@MAIL']) {
        const page = ok<Page>(await kim.call('contacts.list', { filter: word(text) }), 'match owned and followed Contacts');
        expect(page.count).toBe(2);
        expect(new Set(page.contacts.map((c) => c.id))).toEqual(new Set([both.id, alternate.id]));
      }
      const selection = { filter: { all: [filter, word('other@')] } };
      const followed = ok<Page>(await kim.call('contacts.list', selection), 'filter a followed Contact by a secondary address');
      expect(followed.contacts.map((c) => c.id)).toEqual([alternate.id]);
      const exported = ok<{ fileId: string }>(await kim.call('contacts.export.start', { selection, columns: ['email'] }), 'export the same selection');
      expect(await download(h, kim, exported.fileId)).toBe('email\nmain@example.com\n');
      const outside = ok<Page>(await kim.call('contacts.list', { filter: { all: [filter, word('p501@')] } }), 'exclude another owner');
      expect(outside.count).toBe(0);
    });

    const repeated = { all: Array.from({ length: 20 }, () => word('other@')) };
    const long = ok<Page>(await admin.call('contacts.list', { filter: repeated }), 'resolve a long saved filter');
    expect(long.contacts.map((c) => c.id)).toEqual([alternate.id]);
  } finally {
    await h.close();
  }
});
