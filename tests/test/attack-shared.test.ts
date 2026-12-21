// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { afterAll, beforeAll, describe, expect, it } from 'vitest';
import type { Harness } from '../src/index.ts';
import {
  ALL_RIGHTS,
  KESTREL,
  acct,
  applyStaysInReach,
  applyTwiceCopiesOnce,
  asRole,
  bootShared,
  closedLinksOpenNothing,
  code,
  copyIn,
  dupItem,
  duplicatesIn,
  fieldsIn,
  healthcareStarterHidden,
  inSub,
  itemNow,
  jobNow,
  ok,
  overridesSurvivePush,
  protectedStaysProtected,
  pushNow,
  resetDuplicates,
  said,
  shareLink,
  sub,
  tagIn,
  tagSnapshot,
  tagsIn,
  undoTakesApplyBack,
  uniqueName,
  type ItemOut,
  type JobOut,
  type PushOut,
  type SnapOut,
} from './attack-shared.ts';

let h: Harness;
beforeAll(async () => {
  h = await bootShared();
});
afterAll(async () => {
  await h.close();
});

const DUPLICATES = 'Duplicate rules';

describe('Shared items across Sub-accounts and Accounts', () => {
  it('Lee cannot link an item to Acme, alone or beside Birch: not_found, and neither gets a copy', async () => {
    await resetDuplicates(h);
    const item = await dupItem(h, 'not-allowed');
    const lee = acct(h, 'Lee');
    expect(code(await lee.call('shared-items.link', { id: item.id, subAccountIds: [sub(h, 'Acme')] }))).toBe('not_found');
    expect(code(await lee.call('shared-items.link', { id: item.id, subAccountIds: [sub(h, 'Birch'), sub(h, 'Acme')] }))).toBe('not_found');
    expect(code(await lee.call('shared-items.link', { id: item.id, subAccountIds: [sub(h, 'Acme')], preview: true }))).toBe('not_found');
    expect(await duplicatesIn(h, 'Acme')).toBe('allowed');
    expect(await duplicatesIn(h, 'Birch')).toBe('allowed');
    expect((await itemNow(h, item.id)).copies).toEqual([]);
  });

  it('Lee, with every right but no reach to Acme, cannot unlink, return to following or push to Acme; his publish changes only the copies he reaches', async () => {
    await resetDuplicates(h);
    const item = await dupItem(h, 'not-allowed', ['Acme', 'Birch']);
    const lee = acct(h, 'Lee');
    await asRole(h, 'Lee', ALL_RIGHTS, async () => {
      expect(code(await lee.call('shared-items.unlink', { id: item.id, subAccountIds: [sub(h, 'Acme')] }))).toBe('not_found');
      expect(code(await lee.call('shared-items.follow', { id: item.id, subAccountId: sub(h, 'Acme') }))).toBe('not_found');
      expect(code(await lee.call('shared-items.push', { id: item.id, subAccountIds: [sub(h, 'Acme')] })), 'Lee pushing to Acme alone').toBe('forbidden');
      const out = ok<{ push: PushOut }>(await lee.call('shared-items.publish', { id: item.id, definition: { value: 'allowed' } }), 'Lee publishing');
      expect(out.push.results.map((r) => [r.subAccountId, r.status])).toEqual([[sub(h, 'Birch'), 'updated']]);
    });
    expect(await duplicatesIn(h, 'Acme')).toBe('not-allowed');
    expect(await duplicatesIn(h, 'Birch')).toBe('allowed');
    const now = await itemNow(h, item.id);
    expect([copyIn(h, now, 'Acme')?.version, copyIn(h, now, 'Birch')?.version]).toEqual([1, 2]);
    await resetDuplicates(h);
  });

  it("another Account finds nothing of Harbor's item, and cannot link its own item into Harbor's Sub-accounts", async () => {
    await resetDuplicates(h);
    const item = await dupItem(h, 'not-allowed', ['Acme']);
    const pushed = ok<{ push: PushOut }>(await acct(h).call('shared-items.publish', { id: item.id, definition: { value: 'allowed' } }), 'publishing');
    const kestrel = acct(h, KESTREL);
    for (const [tool, input] of [
      ['shared-items.get', { id: item.id }],
      ['shared-items.link', { id: item.id, subAccountIds: [sub(h, 'Kestrel')] }],
      ['shared-items.unlink', { id: item.id, subAccountIds: [sub(h, 'Acme')] }],
      ['shared-items.lock', { id: item.id, locked: true }],
      ['shared-items.publish', { id: item.id, definition: { value: 'not-allowed' } }],
      ['shared-items.push', { id: item.id }],
      ['shared-items.follow', { id: item.id, subAccountId: sub(h, 'Acme') }],
      ['shared-items.pushes.get', { id: pushed.push.id }],
      ['shared-items.pushes.rollback', { id: pushed.push.id }],
      ['shared-items.pushes.pause', { id: pushed.push.id }],
    ] as const) {
      expect(code(await kestrel.call(tool, input)), tool).toBe('not_found');
    }
    expect(code(await inSub(h, 'Kestrel', KESTREL).call('shared-items.override', { id: item.id }))).toBe('not_found');
    expect(code(await kestrel.call('activity-log.undo', { entryId: pushed.push.entryId }))).toBe('not_found');
    const own = ok<ItemOut>(await kestrel.call('shared-items.create', { kind: 'setting', name: 'Kestrel rule', key: 'contacts.duplicates', definition: { value: 'not-allowed' } }), "Kestrel's own item");
    expect(code(await kestrel.call('shared-items.link', { id: own.id, subAccountIds: [sub(h, 'Acme')] }))).toBe('not_found');
    expect(await duplicatesIn(h, 'Acme')).toBe('allowed');
    const now = await itemNow(h, item.id);
    expect([now.version, now.locked, copyIn(h, now, 'Acme')?.version]).toEqual([2, false, 2]);
    await resetDuplicates(h);
  });

  it('a copy that is not one of this Sub-account is not reported as linked here', async () => {
    const item = await dupItem(h, 'allowed', ['Acme']);
    const acmeObject = copyIn(h, item, 'Acme')?.objectId;
    expect(acmeObject).toBeDefined();
    const fromBirch = ok<{ linked: boolean }>(await inSub(h, 'Birch').call('shared-items.copies.get', { objectId: acmeObject }), 'asking from Birch');
    expect(fromBirch.linked).toBe(false);
    const fromAcme = ok<{ linked: boolean }>(await inSub(h, 'Acme').call('shared-items.copies.get', { objectId: acmeObject }), 'asking from Acme');
    expect(fromAcme.linked).toBe(true);
  });

  it('regression: two Shared items link the same setting into one Sub-account, so each push overwrites the other and copies.get names only one of them', async () => {
    await resetDuplicates(h);
    const first = await dupItem(h, 'not-allowed', ['Acme']);
    const second = await dupItem(h, 'allowed');
    const linked = await acct(h).call('shared-items.link', { id: second.id, subAccountIds: [sub(h, 'Acme')] });
    const a = copyIn(h, await itemNow(h, first.id), 'Acme');
    const b = copyIn(h, await itemNow(h, second.id), 'Acme');
    const value = await duplicatesIn(h, 'Acme');
    await resetDuplicates(h);
    const bothFollowOne = a?.state === 'following' && b?.state === 'following' && a.objectId === b.objectId;
    expect(bothFollowOne, `both items follow Acme's one duplicate rule, now ${value} (${said(linked)})`).toBe(false);
  });

  it('kinds that are customer data, connections or numbers cannot be made Shared items', async () => {
    for (const kind of ['contact', 'contacts', 'record', 'conversation', 'phone-number', 'payment-account', 'channel-account', 'user', 'member']) {
      const outcome = await acct(h).call('shared-items.create', { kind, name: `Not ${kind}`, definition: {} });
      expect(code(outcome), kind).toBe('invalid_input');
    }
  });
});

describe('Overrides, locks and pushes', () => {
  it("a publish skips a Sub-account's overridden copy and keeps its own value", async () => {
    await overridesSurvivePush(h);
  });

  it('a locked copy cannot be overridden, and the refusal names the Account', async () => {
    await resetDuplicates(h);
    const item = await dupItem(h, 'not-allowed', ['Acme']);
    ok(await acct(h).call('shared-items.lock', { id: item.id, locked: true }), 'locking');
    const outcome = await inSub(h, 'Acme', 'Acme Admin').call('shared-items.override', { id: item.id });
    expect(code(outcome)).toBe('forbidden');
    expect(said(outcome)).toContain('Harbor');
    expect(copyIn(h, await itemNow(h, item.id), 'Acme')?.state).toBe('following');
    await resetDuplicates(h);
  });

  it("regression: a locked copy is changed directly through its module's own tool (contacts.settings.update), with no refusal", async () => {
    await resetDuplicates(h);
    const item = await dupItem(h, 'not-allowed', ['Acme']);
    ok(await acct(h).call('shared-items.lock', { id: item.id, locked: true }), 'locking');
    const outcome = await inSub(h, 'Acme', 'Acme Admin').call('contacts.settings.update', { duplicates: 'allowed' });
    const value = await duplicatesIn(h, 'Acme');
    await resetDuplicates(h);
    expect(code(outcome), 'editing the locked copy directly').toBe('forbidden');
    expect(value).toBe('not-allowed');
  });

  it("regression: a locked copy is overwritten through a nested path other than the push tools: snapshots.apply with replace naming it", async () => {
    await resetDuplicates(h);
    const item = await dupItem(h, 'allowed', ['Acme']);
    ok(await acct(h).call('shared-items.lock', { id: item.id, locked: true }), 'locking');
    ok(await inSub(h, 'Cedar').call('contacts.settings.update', { duplicates: 'not-allowed' }), "Cedar's rule");
    const snap = ok<SnapOut>(await acct(h).call('snapshots.create', { name: uniqueName('Cedar rules'), fromSubAccountId: sub(h, 'Cedar'), items: [{ kind: 'setting', all: true }] }), 'a Snapshot of Cedar');
    const applied = await acct(h).call('snapshots.apply', {
      id: snap.id,
      subAccountIds: [sub(h, 'Acme')],
      replace: [{ subAccountId: sub(h, 'Acme'), kind: 'setting', name: DUPLICATES }],
    });
    const value = await duplicatesIn(h, 'Acme');
    await resetDuplicates(h);
    void applied;
    expect(value, "the locked copy's value after the apply").toBe('allowed');
  });

  it('regression: a setting value its module refuses is published as a new version, and every copy fails on it', async () => {
    await resetDuplicates(h);
    const item = await dupItem(h, 'not-allowed', ['Acme', 'Birch']);
    const outcome = await acct(h).call('shared-items.publish', { id: item.id, definition: { value: 'sometimes' } });
    const now = await itemNow(h, item.id);
    await resetDuplicates(h);
    expect(code(outcome), said(outcome)).toBe('invalid_input');
    expect(now.version).toBe(1);
  });

  it('regression: a rollback by someone who reaches only some copies marks the whole push rolled back, so the copies outside their reach can never be rolled back', async () => {
    await resetDuplicates(h);
    const item = await dupItem(h, 'not-allowed', ['Acme', 'Birch']);
    const out = ok<{ push: PushOut }>(await acct(h).call('shared-items.publish', { id: item.id, definition: { value: 'allowed' } }), 'publishing to Acme and Birch');
    expect((await pushNow(h, out.push.id)).results.map((r) => r.status)).toEqual(['updated', 'updated']);
    await asRole(h, 'Lee', ALL_RIGHTS, async () => ok(await acct(h, 'Lee').call('shared-items.pushes.rollback', { id: out.push.id }), 'Lee rolling back what he reaches'));
    expect(await duplicatesIn(h, 'Birch')).toBe('not-allowed');
    const owner = await acct(h).call('shared-items.pushes.rollback', { id: out.push.id });
    const acme = await duplicatesIn(h, 'Acme');
    const copy = copyIn(h, await itemNow(h, item.id), 'Acme');
    await resetDuplicates(h);
    expect(code(owner), `the Owner rolling back the rest: ${said(owner)}`).toBe('ok');
    expect([acme, copy?.version]).toEqual(['not-allowed', 1]);
  });

  it('regression: undoing a publish as someone who reaches only some copies puts the item back a version while the copies outside their reach stay on the newer one', async () => {
    await resetDuplicates(h);
    const item = await dupItem(h, 'not-allowed', ['Acme', 'Birch']);
    const out = ok<{ push: PushOut }>(await acct(h).call('shared-items.publish', { id: item.id, definition: { value: 'allowed' } }), 'publishing to Acme and Birch');
    const undo = await asRole(h, 'Lee', ALL_RIGHTS, () => acct(h, 'Lee').call('activity-log.undo', { entryId: out.push.entryId }));
    const now = await itemNow(h, item.id);
    const acme = await duplicatesIn(h, 'Acme');
    await resetDuplicates(h);
    expect(acme, `Acme, outside Lee's reach, after his undo (${said(undo)})`).toBe('allowed');
    for (const c of now.copies) expect(c.version, `${c.subAccountId}'s copy against item version ${now.version}`).toBeLessThanOrEqual(now.version);
  });
});

describe('Snapshots across Sub-accounts and Accounts', () => {
  it('Lee applies to Birch and Acme at once: not_found, and nothing reaches Birch', async () => {
    await applyStaysInReach(h);
  });

  it('Lee cannot make a Snapshot of Acme, preview or update into Acme, or read its history', async () => {
    const { snap, tag } = await tagSnapshot(h);
    ok(await acct(h).call('snapshots.apply', { id: snap.id, subAccountIds: [sub(h, 'Cedar')] }), 'applying to Cedar');
    const lee = acct(h, 'Lee');
    const calls: [string, Record<string, unknown>][] = [
      ['snapshots.create', { name: 'From Acme', fromSubAccountId: sub(h, 'Acme'), items: [{ kind: 'tag', all: true }] }],
      ['snapshots.create', { name: 'From Acme', fromSubAccountId: sub(h, 'Acme'), items: [{ kind: 'tag', id: tag.id }] }],
      ['snapshots.apply.preview', { id: snap.id, subAccountIds: [sub(h, 'Acme')] }],
      ['snapshots.update-applied', { id: snap.id, version: 1, subAccountIds: [sub(h, 'Acme')] }],
      ['snapshots.update-applied.preview', { id: snap.id, version: 1, subAccountIds: [sub(h, 'Acme')] }],
      ['snapshots.history.get', { subAccountId: sub(h, 'Acme') }],
    ];
    for (const [tool, input] of calls) expect(code(await lee.call(tool, input)), tool).toBe('not_found');
  });

  it("an apply's results show Lee only the Sub-accounts he reaches", async () => {
    const { snap } = await tagSnapshot(h);
    const job = ok<JobOut>(await acct(h).call('snapshots.apply', { id: snap.id, subAccountIds: [sub(h, 'Acme'), sub(h, 'Birch')] }), 'applying to Acme and Birch');
    const seen = ok<{ jobs: JobOut[] }>(await acct(h, 'Lee').call('snapshots.history.get', { jobId: job.jobId }), "Lee reading the job");
    expect(seen.jobs.flatMap((j) => j.results.map((r) => r.subAccountId))).toEqual([sub(h, 'Birch')]);
  });

  it("another Account finds none of Harbor's Snapshots, jobs or links by id", async () => {
    const { snap } = await tagSnapshot(h);
    const job = ok<JobOut>(await acct(h).call('snapshots.apply', { id: snap.id, subAccountIds: [sub(h, 'Cedar')] }), 'applying');
    const link = await shareLink(h, snap.id);
    const kestrel = acct(h, KESTREL);
    const calls: [string, Record<string, unknown>][] = [
      ['snapshots.get', { id: snap.id }],
      ['snapshots.get', { id: snap.id, files: true }],
      ['snapshots.update', { id: snap.id, name: 'Taken' }],
      ['snapshots.delete', { id: snap.id }],
      ['snapshots.apply', { id: snap.id, subAccountIds: [sub(h, 'Kestrel')] }],
      ['snapshots.apply.preview', { id: snap.id, subAccountIds: [sub(h, 'Kestrel')] }],
      ['snapshots.share-links.create', { id: snap.id }],
      ['snapshots.share-links.revoke', { id: link.id }],
      ['snapshots.history.get', { jobId: job.jobId }],
      ['snapshots.history.get', { snapshotId: snap.id }],
      ['snapshots.update-applied', { id: snap.id, version: 1 }],
    ];
    for (const [tool, input] of calls) expect(code(await kestrel.call(tool, input)), tool).toBe('not_found');
    expect(code(await kestrel.call('activity-log.undo', { entryId: job.entryId }))).toBe('not_found');
    const mine = ok<{ snapshots: SnapOut[] }>(await kestrel.call('snapshots.list', {}), "listing Kestrel's Snapshots");
    expect(mine.snapshots.some((s) => s.id === snap.id)).toBe(false);
  });

  it('a Snapshot never holds Contacts, conversations, numbers or another Sub-account\'s items, and a refused choice makes nothing', async () => {
    const owner = acct(h);
    const contact = ok<{ id: string }>(await inSub(h, 'Acme').call('contacts.create', { firstName: 'Kept', email: `${uniqueName('kept').replace(' ', '-')}@example.com` }), 'a Contact');
    const birchTag = await tagIn(h, 'Birch', uniqueName('Birch only'));
    const before = (await h.pools.admin.query<{ n: string }>('SELECT count(*) AS n FROM snapshots')).rows[0]?.n;
    const choices: unknown[][] = [
      [{ kind: 'contact', all: true }],
      [{ kind: 'contact', id: contact.id }],
      [{ kind: 'conversation', all: true }],
      [{ kind: 'phone-number', all: true }],
      [{ kind: 'payment-account', all: true }],
      [{ kind: 'tag', id: contact.id }],
      [{ kind: 'custom-field', id: contact.id }],
      [{ kind: 'tag', id: birchTag.id }],
      [],
    ];
    for (const items of choices) {
      const outcome = await owner.call('snapshots.create', { name: 'Refused', fromSubAccountId: sub(h, 'Acme'), items });
      expect(outcome.ok, JSON.stringify(items)).toBe(false);
    }
    const after = (await h.pools.admin.query<{ n: string }>('SELECT count(*) AS n FROM snapshots')).rows[0]?.n;
    expect(after).toBe(before);
    const all = ok<SnapOut>(await owner.call('snapshots.create', { name: uniqueName('Every tag'), fromSubAccountId: sub(h, 'Acme'), items: [{ kind: 'tag', all: true }, { kind: 'custom-field', all: true }] }), 'every tag and field');
    const { rows } = await h.pools.admin.query<{ content: string }>('SELECT content::text AS content FROM snapshot_versions WHERE snapshot_id = $1', [all.id]);
    const held = rows.map((r) => r.content).join('\n');
    expect(held).not.toContain(contact.id);
    expect(held).not.toContain(birchTag.id);
    expect(held).not.toContain(birchTag.name);
  });
});

describe('Share links and protected copies', () => {
  it('a revoked link, an expired link and a made-up token import nothing', async () => {
    await closedLinksOpenNothing(h);
  });

  it('a link of a deleted Snapshot imports nothing, and works again once the delete is undone', async () => {
    const { snap } = await tagSnapshot(h);
    const link = await shareLink(h, snap.id);
    await acct(h).call('snapshots.delete', { id: snap.id });
    const kestrel = acct(h, KESTREL);
    expect(code(await kestrel.call('snapshots.import', { token: link.token }))).toBe('invalid_input');
    const { rows } = await h.pools.admin.query<{ id: string }>(
      `SELECT e.id FROM activity_log e WHERE e.account_id = $1 AND e.action = 'snapshots.delete' ORDER BY e.at DESC, e.id DESC LIMIT 1`,
      [h.world.account('Harbor').id],
    );
    ok(await acct(h).call('activity-log.undo', { entryId: rows[0]?.id }), 'undoing the delete');
    expect(code(await kestrel.call('snapshots.import', { token: link.token }))).toBe('ok');
  });

  it('a protected copy cannot be shared on or exported', async () => {
    await protectedStaysProtected(h);
  });

  it('regression: a link made for the latest version also shares every version made after it', async () => {
    const { snap } = await tagSnapshot(h);
    const link = await shareLink(h, snap.id);
    const later = await tagIn(h, 'Acme', uniqueName('Added after sharing'));
    ok(await acct(h).call('snapshots.update', { id: snap.id, items: [{ kind: 'tag', id: snap.versions[0]?.items[0]?.sourceId }, { kind: 'tag', id: later.id }] }), 'making version 2');
    const copy = ok<SnapOut>(await acct(h, KESTREL).call('snapshots.import', { token: link.token }), 'importing');
    expect(copy.versions.flatMap((v) => v.items.map((i) => i.name))).not.toContain(later.name);
  });

  it('regression: a protected copy is shared on unprotected by applying it and making a Snapshot of the Sub-account it landed in', async () => {
    const { snap, tag } = await tagSnapshot(h);
    const link = await shareLink(h, snap.id, { protected: true });
    const kestrel = acct(h, KESTREL);
    const copy = ok<SnapOut>(await kestrel.call('snapshots.import', { token: link.token }), 'importing protected');
    ok(await kestrel.call('snapshots.apply', { id: copy.id, subAccountIds: [sub(h, 'Kestrel')] }), 'applying it to Kestrel');
    const again = await kestrel.call('snapshots.create', { name: 'Mine now', fromSubAccountId: sub(h, 'Kestrel'), items: [{ kind: 'tag', all: true }] });
    const relinked = again.ok ? await kestrel.call('snapshots.share-links.create', { id: (again.data as SnapOut).id }) : again;
    const held = again.ok ? (again.data as SnapOut).versions.flatMap((v) => v.items.map((i) => i.name)) : [];
    expect(held.includes(tag.name) && relinked.ok, `${tag.name} shared on from a protected copy (${said(relinked)})`).toBe(false);
  });
});

describe('Applying and updating', () => {
  it('a Snapshot applied twice copies each item once', async () => {
    await applyTwiceCopiesOnce(h);
  });

  it('regression: applies of one Snapshot to one Sub-account at once overwrite each other\'s placement, so a later apply takes the copy for the Sub-account\'s own item', async () => {
    const name = uniqueName('Raced field');
    const field = ok<{ id: string }>(await inSub(h, 'Acme').call('custom-fields.create', { kind: 'contact', name, type: 'text' }), 'a field');
    const snap = ok<SnapOut>(await acct(h).call('snapshots.create', { name: uniqueName('Raced'), fromSubAccountId: sub(h, 'Acme'), items: [{ kind: 'custom-field', id: field.id }] }), 'the Snapshot');
    const all = await Promise.all([0, 1, 2, 3].map(() => acct(h).call('snapshots.apply', { id: snap.id, subAccountIds: [sub(h, 'Cedar')] })));
    expect(all.some((o) => o.ok), all.map(said).join(' / ')).toBe(true);
    expect(await fieldsIn(h, 'Cedar', name)).toHaveLength(1);
    const third = await jobNow(h, ok<JobOut>(await acct(h).call('snapshots.apply', { id: snap.id, subAccountIds: [sub(h, 'Cedar')] }), 'a third apply').jobId);
    expect(third.results[0], 'the third apply still knows the field as the Snapshot\'s copy').toMatchObject({ copied: [], kept: [] });
  });

  it("regression: applying a Snapshot's new version where an earlier one was applied changes nothing, yet records the new version, so update-applied then refuses", async () => {
    const { snap, tag } = await tagSnapshot(h, 'red');
    ok(await acct(h).call('snapshots.apply', { id: snap.id, subAccountIds: [sub(h, 'Cedar')] }), 'applying version 1');
    ok(await inSub(h, 'Acme').call('tags.update', { id: tag.id, color: 'blue' }), "changing Acme's tag");
    ok(await acct(h).call('snapshots.update', { id: snap.id }), 'making version 2');
    ok(await acct(h).call('snapshots.apply', { id: snap.id, subAccountIds: [sub(h, 'Cedar')] }), 'applying the latest, version 2');
    let color = (await tagsIn(h, 'Cedar', tag.name))[0]?.color;
    if (color !== 'blue') {
      const update = await acct(h).call('snapshots.update-applied', { id: snap.id, version: 2, subAccountIds: [sub(h, 'Cedar')] });
      expect(code(update), `bringing Cedar up to version 2: ${said(update)}`).toBe('ok');
      color = (await tagsIn(h, 'Cedar', tag.name))[0]?.color;
    }
    expect(color).toBe('blue');
  });

  it('undoing an apply takes back every copy it made, in one step', async () => {
    await undoTakesApplyBack(h);
  });

  it("Lee's undo of an apply that reached Acme and Birch never touches Acme's copies", async () => {
    const { tag } = await tagSnapshot(h);
    const name = uniqueName('Both');
    const second = await tagIn(h, 'Acme', name);
    const both = ok<SnapOut>(await acct(h).call('snapshots.create', { name: uniqueName('Two tags'), fromSubAccountId: sub(h, 'Acme'), items: [{ kind: 'tag', id: tag.id }, { kind: 'tag', id: second.id }] }), 'the Snapshot');
    ok(await inSub(h, 'Acme').call('tags.update', { id: tag.id, name: `${tag.name} source` }), 'renaming');
    ok(await inSub(h, 'Acme').call('tags.update', { id: second.id, name: `${name} source` }), 'renaming');
    const job = ok<JobOut>(await acct(h).call('snapshots.apply', { id: both.id, subAccountIds: [sub(h, 'Acme'), sub(h, 'Birch')] }), 'applying to Acme and Birch');
    expect((await jobNow(h, job.jobId)).results.map((r) => r.copied.length)).toEqual([2, 2]);
    const undo = await asRole(h, 'Lee', ALL_RIGHTS, () => acct(h, 'Lee').call('activity-log.undo', { entryId: job.entryId }));
    expect((await tagsIn(h, 'Acme', tag.name)).length, `Acme's copy after Lee's undo (${said(undo)})`).toBe(1);
    expect((await tagsIn(h, 'Acme', name)).length).toBe(1);
  });

  it('the healthcare starter is never listed, applied, previewed or copied', async () => {
    await healthcareStarterHidden(h);
  });

  it('a retry names only an apply of the same source', async () => {
    const a = await tagSnapshot(h);
    const b = await tagSnapshot(h);
    const job = ok<JobOut>(await acct(h).call('snapshots.apply', { id: a.snap.id, subAccountIds: [sub(h, 'Cedar')] }), 'applying a');
    expect(code(await acct(h).call('snapshots.apply', { id: b.snap.id, subAccountIds: [sub(h, 'Cedar')], retryOf: job.jobId }))).toBe('invalid_input');
    expect(code(await acct(h).call('snapshots.apply', { starterId: 'plumbing', subAccountIds: [sub(h, 'Cedar')], retryOf: job.jobId }))).toBe('invalid_input');
    expect(await tagsIn(h, 'Cedar', b.tag.name)).toHaveLength(0);
  });
});
