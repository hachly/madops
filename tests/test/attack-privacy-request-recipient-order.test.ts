// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { randomUUID } from 'node:crypto';
import { expect, it } from 'vitest';
import { acceptanceTemplate } from '../src/acceptance/index.ts';
import { boot, type Harness, type Outcome } from '../src/index.ts';
import { ok, rest } from './attack-records.ts';

async function waitForRecordWaiters(h: Harness, holder: number, count: number) {
  await expect.poll(async () => {
    const result = await h.pools.admin.query<{ waiting: number }>(
      `WITH RECURSIVE queue(pid) AS (
         SELECT $1::integer UNION
         SELECT other.pid FROM pg_stat_activity other JOIN queue ON queue.pid = ANY(pg_blocking_pids(other.pid))
          WHERE other.datname = current_database()
       ) SELECT (count(*) - 1)::integer AS waiting FROM queue`,
      [holder],
    );
    return result.rows[0]?.waiting;
  }, { timeout: 15_000 }).toBeGreaterThanOrEqual(count);
}

it('leaves an open privacy request available during a Contact edit, then emails its current address one decline reason', async () => {
  const h = await boot({ template: await acceptanceTemplate(), engine: true });
  try {
    const owner = rest(h);
    const oldEmail = 'previous-contact@example.com';
    const newEmail = 'current-contact@example.com';
    const reason = 'An invoice is still open.';
    const contact = ok<{ id: string }>(await owner.call('contacts.create', { firstName: 'Avery', email: oldEmail }), 'create Contact');
    const request = ok<{ id: string }>(await owner.call('erasure-requests.create', { contactId: contact.id, source: 'email' }), 'file request');
    const decision = { id: request.id, reason };
    const operationId = randomUUID();
    const hold = await h.pools.admin.connect();
    let editing: Promise<Outcome> | undefined;
    let declining: Promise<Outcome> | undefined;
    try {
      await hold.query('BEGIN');
      const locked = await hold.query<{ pid: number }>('SELECT pg_backend_pid() AS pid FROM records WHERE id=$1 FOR UPDATE', [contact.id]);
      const holder = locked.rows[0]!.pid;
      editing = owner.call('contacts.update', { id: contact.id, email: newEmail });
      await waitForRecordWaiters(h, holder, 1);
      declining = owner.call('erasure-requests.decline', decision, { operationId });
      await waitForRecordWaiters(h, holder, 2);
      const available = await h.pools.admin.query<{ status: string }>(
        "SELECT data->>'status' AS status FROM platform_objects WHERE id=$1 FOR UPDATE SKIP LOCKED", [request.id],
      );
      expect(available.rows, 'the decision waits for the Contact before taking the request').toEqual([{ status: 'open' }]);
    } finally {
      await hold.query('ROLLBACK');
      hold.release();
      if (editing) ok(await editing, 'save the corrected email');
      if (declining) ok(await declining, 'decline the request');
    }
    const replay = ok(await owner.call('erasure-requests.decline', decision, { operationId }), 'replay the decision');
    expect(replay).toMatchObject({ status: 'declined', reason });
    ok(await owner.call('erasure-requests.decline', decision), 'read the already declined request');
    await h.engine!.settle();
    const letters = h.fakes.email.sent.filter(mail => mail.text?.includes(reason));
    expect(letters.map(mail => mail.to)).toEqual([[newEmail]]);
    expect(letters[0]?.text?.split(reason)).toHaveLength(2);
    expect(ok(await owner.call('contacts.get', { id: contact.id }), 'read retained Contact')).toMatchObject({ email: newEmail });
  } finally { await h.close(); }
}, 120_000);

it('a replayed portal decline tells the current Contact once at their corrected address', async () => {
  const h = await boot({ template: await acceptanceTemplate(), engine: true });
  try {
    const engine = h.engine!;
    const owner = rest(h);
    const oldEmail = 'previous-portal@example.com';
    const newEmail = 'current-portal@example.com';
    const reason = 'The service agreement is still active.';
    const contact = ok<{ id: string }>(await owner.call('contacts.create', { firstName: 'Avery', email: oldEmail }), 'create Contact');
    const request = ok<{ id: string }>(await owner.call('erasure-requests.create', { contactId: contact.id, source: 'portal' }), 'record a request received through the portal');
    const restore = engine.relay.hold(event => event.kind === 'business' && event.type === 'memberships.erasure.declined');
    try {
      ok(await owner.call('memberships.erasure-requests.decide', { id: request.id, action: 'decline', reason }), 'decline the portal request');
      await engine.settle();
    } finally { restore(); }

    const held = await h.pools.admin.connect();
    let editing: Promise<Outcome> | undefined;
    let delivery: Promise<number> | undefined;
    try {
      await held.query('BEGIN');
      const locked = await held.query<{ pid: number }>('SELECT pg_backend_pid() AS pid FROM records WHERE id=$1 FOR UPDATE', [contact.id]);
      const holder = locked.rows[0]!.pid;
      editing = owner.call('contacts.update', { id: contact.id, firstName: 'Jordan', email: newEmail });
      await waitForRecordWaiters(h, holder, 1);
      delivery = engine.relay.release(events => [...events, ...events]);
      await waitForRecordWaiters(h, holder, 2);
    } finally {
      await held.query('ROLLBACK');
      held.release();
      if (editing) ok(await editing, 'save portal Contact details');
      if (delivery) await delivery;
    }
    await engine.settle();
    const notices = h.fakes.email.sent.filter(mail => mail.text?.includes(reason));
    expect(notices.map(mail => ({ to: mail.to })))
      .toEqual([{ to: [newEmail] }]);
    expect(notices[0]?.text?.split(reason)).toHaveLength(2);
  } finally { await h.close(); }
}, 120_000);
