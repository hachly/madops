// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { expect, it } from 'vitest';
import { acceptanceTemplate } from '../src/acceptance/index.ts';
import { boot, type Harness, type Outcome } from '../src/index.ts';
import { ok, rest } from './attack-payments.ts';

async function waitForWriters(h: Harness, holder: number, minimum: number) {
  await expect.poll(async () => {
    const result = await h.pools.admin.query<{ waiting: number }>(
      `WITH RECURSIVE waiting(pid) AS (
         SELECT $1::int UNION
         SELECT a.pid FROM pg_stat_activity a JOIN waiting ON waiting.pid = ANY(pg_blocking_pids(a.pid))
          WHERE a.datname=current_database()
       ) SELECT (count(*)-1)::int AS waiting FROM waiting`, [holder],
    );
    return result.rows[0]?.waiting;
  }, { timeout: 15_000 }).toBeGreaterThanOrEqual(minimum);
}

it.each(['reply', 'share', 'withdrawal'] as const)('a queued %s notice respects the Member change committed first and relay redelivery', async kind => {
  const h = await boot({ template: await acceptanceTemplate(), engine: true });
  try {
    const staff = rest(h);
    const engine = h.engine!;
    const initial = 'mona.' + kind + '@baysidedental.example';
    const current = 'jules.' + kind + '@baysidedental.example';
    const person = ok<{ id: string }>(await staff.call('contacts.create', { firstName: 'Mona', email: initial }), 'create a Contact');
    ok(await staff.call('memberships.portal.update', { enabled: true, parts: { courses: true, files: true } }), 'enable the portal');
    ok(await staff.call('memberships.portal.publish', {}), 'publish the portal');
    const course = ok<{ id: string; modules: { lessons: { id: string }[] }[] }>(await staff.call('memberships.courses.create', {
      name: 'First aid', modules: [{ name: 'Practice', lessons: [{ name: 'Materials', kind: 'text', body: 'Bring the practice sheet.' }] }],
    }), 'create the course');
    const lesson = course.modules[0]!.lessons[0]!.id;
    ok(await staff.call('memberships.courses.publish', { id: course.id }), 'publish the course');
    const offer = ok<{ id: string }>(await staff.call('memberships.offers.create', { name: 'First aid class', items: [{ kind: 'course', id: course.id }] }), 'create the Offer');
    ok(await staff.call('memberships.offers.publish', { id: offer.id }), 'publish the Offer');
    ok(await staff.call('memberships.members.invite', { contactIds: [person.id], offerIds: [offer.id] }), 'invite the Member');
    const member = h.member('Acme', person.id, { signIn: true }).driver('rest');
    const file = kind === 'reply' ? null : ok<{ id: string }>(await staff.call('records.files.upload', {
      recordId: person.id, name: 'Practice notes.txt', contentType: 'text/plain', contentBase64: Buffer.from('Use the practice sheet.').toString('base64'),
    }), 'attach the practice notes');
    const comment = kind === 'reply' ? ok<{ id: string }>(await member.call('memberships.comments.create', { lessonId: lesson, body: 'Can I bring my own bandage?' }), 'ask the instructor') : null;
    const mark = await engine.relay.mark();
    const sentBefore = h.fakes.email.sent.length;
    const eventType = kind === 'reply' ? 'memberships.comment.created' : 'memberships.portal.files-shared';
    const stopHolding = engine.relay.hold(e => e.kind === 'business' && e.type === eventType);
    try {
      if (comment) ok(await staff.call('memberships.comments.create', { lessonId: lesson, parentId: comment.id, body: 'Please bring two clean bandages.' }), 'reply in the lesson');
      else ok(await staff.call('memberships.portal.files.share', { contactId: person.id, fileIds: [file!.id] }), 'share the notes');
      await engine.settle();
    } finally { stopHolding(); }

    const gate = await h.pools.admin.connect();
    let change: Promise<Outcome> | undefined;
    let released: Promise<number> | undefined;
    try {
      await gate.query('BEGIN');
      const { rows } = await gate.query<{ pid: number }>('SELECT pg_backend_pid() AS pid FROM records WHERE id=$1 FOR UPDATE', [person.id]);
      const pid = rows[0]!.pid;
      change = kind === 'withdrawal'
        ? staff.call('memberships.portal.files.unshare', { contactId: person.id, fileIds: [file!.id] })
        : staff.call('contacts.update', { id: person.id, firstName: 'Jules', email: current });
      await waitForWriters(h, pid, 1);
      released = engine.relay.release();
      await Promise.race([waitForWriters(h, pid, 2), released]);
    } finally {
      await gate.query('ROLLBACK');
      gate.release();
      if (change) ok(await change, 'commit the earlier staff change');
    }
    expect(await released).toBe(1);
    await engine.relay.rewind(mark);
    await h.dispatch!.settle();
    const mails = h.fakes.email.sent.slice(sentBefore).filter(mail => kind === 'reply' ? mail.subject.includes('replied to your comment') : mail.subject.includes('shared a file'));
    if (kind === 'withdrawal') {
      expect(mails).toHaveLength(0);
      expect(ok(await member.call('memberships.portal.files.list', {}), 'read the Member portal after withdrawal')).toMatchObject({ files: [] });
    } else {
      expect(mails.map(mail => mail.to)).toEqual([[current]]);
      expect(mails[0]?.text).toContain(kind === 'reply' ? 'Please bring two clean bandages.' : 'Practice notes.txt');
    }
  } finally { await h.close(); }
}, 120_000);

it.each(['approval', 'expiry', 'revoked'] as const)('the scheduled %s email reflects the committed recipient and certificate state', async kind => {
  const h = await boot({ template: await acceptanceTemplate(), engine: true });
  try {
    const staff = rest(h);
    const engine = h.engine!;
    const oldAddress = 'leslie.' + kind + '@example.com';
    const newAddress = 'casey.' + kind + '@example.com';
    const person = ok<{ id: string }>(await staff.call('contacts.create', { firstName: 'Leslie', email: oldAddress }), 'create the Contact');
    ok(await staff.call('memberships.portal.update', { enabled: true, parts: { communities: true, courses: true } }), 'enable the portal');
    ok(await staff.call('memberships.portal.publish', {}), 'publish the portal');
    const course = ok<{ id: string }>(await staff.call('memberships.courses.create', {
      name: 'Volunteer orientation', modules: [{ name: 'Getting started', lessons: [{ name: 'First session', kind: 'text', body: 'Meet at the reception desk.' }] }],
    }), 'create the course');
    ok(await staff.call('memberships.courses.publish', { id: course.id }), 'publish the course');
    const offer = ok<{ id: string }>(await staff.call('memberships.offers.create', { name: 'Volunteer pass', items: [{ kind: 'course', id: course.id }] }), 'create the Offer');
    ok(await staff.call('memberships.offers.publish', { id: offer.id }), 'publish the Offer');
    ok(await staff.call('memberships.members.invite', { contactIds: [person.id], offerIds: [offer.id] }), 'invite the Member');
    const member = h.member('Acme', person.id, { signIn: true }).driver('rest');
    const group = kind === 'approval' ? ok<{ id: string }>(await staff.call('memberships.communities.create', { name: 'Volunteer circle', joinPolicy: 'request' }), 'create the group') : null;
    const template = kind !== 'approval' ? ok<{ id: string }>(await staff.call('memberships.certificates.templates.update', {
      name: 'Volunteer qualification', title: 'Volunteer qualification', expiresDays: 2, reminderDays: 2,
    }), 'create the qualification template') : null;
    if (group) {
      ok(await staff.call('memberships.communities.update', { id: group.id, listed: true }), 'list the group');
      expect(ok(await member.call('memberships.communities.join', { id: group.id, answers: [] }), 'apply for the group')).toMatchObject({ status: 'requested' });
    }
    await engine.settle();
    await engine.stop();
    const sentBefore = h.fakes.email.sent.length;
    const certificate = template ? ok<{ certificates: { id: string; number: string }[] }>(await staff.call('memberships.certificates.issue',
      { templateId: template.id, contactIds: [person.id] }), 'issue the certificate').certificates[0]! : null;
    if (group) ok(await staff.call('memberships.join-requests.decide', { communityId: group.id, contactId: person.id, approve: true }), 'admit the Member');
    const isNotice = (mail: { subject: string }) => group ? mail.subject.includes("You're in: Volunteer circle") : mail.subject.includes('expires on');
    expect(h.fakes.email.sent.slice(sentBefore).filter(isNotice)).toHaveLength(0);
    const gate = await h.pools.admin.connect();
    let edit: Promise<Outcome> | undefined;
    let revoke: Promise<Outcome> | undefined;
    let due: Promise<void> | undefined;
    try {
      await gate.query('BEGIN');
      const { rows } = await gate.query<{ pid: number }>('SELECT pg_backend_pid() AS pid FROM records WHERE id=$1 FOR UPDATE', [person.id]);
      const holder = rows[0]!.pid;
      edit = staff.call('contacts.update', { id: person.id, firstName: 'Casey', email: newAddress });
      await waitForWriters(h, holder, 1);
      due = engine.deploy().then(() => engine.settle());
      await Promise.race([waitForWriters(h, holder, 2), due]);
      if (kind === 'revoked') {
        revoke = staff.call('memberships.certificates.revoke', { id: certificate!.id });
        await Promise.race([revoke, waitForWriters(h, holder, 3)]);
      }
    } finally {
      await gate.query('ROLLBACK');
      gate.release();
      if (edit) ok(await edit, 'save the corrected contact');
      if (revoke) ok(await revoke, 'revoke the qualification');
    }
    await due;
    await engine.settle();
    await h.dispatch!.settle();
    const mails = h.fakes.email.sent.slice(sentBefore).filter(isNotice);
    if (kind === 'revoked') {
      expect(mails).toHaveLength(0);
      const result = ok<{ certificates: { id: string; status: string }[] }>(await member.call('memberships.certificates.list', {}), 'read the Member certificate');
      expect(result.certificates.find(c => c.id === certificate!.id)?.status).toBe('revoked');
    } else {
      expect(mails.map(mail => mail.to)).toEqual([[newAddress]]);
      expect(mails[0]?.text).toContain(group ? 'Volunteer circle' : certificate!.number);
    }
  } finally { await h.close(); }
}, 120_000);

it.each(['cancelled', 'reminder'] as const)('the event %s reaches current attendees at their committed addresses', async kind => {
  const h = await boot({ template: await acceptanceTemplate(), engine: true });
  try {
    const staff = rest(h);
    const engine = h.engine!;
    ok(await staff.call('memberships.portal.update', { enabled: true, parts: { courses: true, events: true } }), 'enable events');
    ok(await staff.call('memberships.portal.publish', {}), 'publish the portal');
    const course = ok<{ id: string }>(await staff.call('memberships.courses.create', { name: 'Studio basics',
      modules: [{ name: 'Introduction', lessons: [{ name: 'Welcome', kind: 'text', body: 'Please wear sturdy shoes.' }] }] }), 'create the course');
    ok(await staff.call('memberships.courses.publish', { id: course.id }), 'publish the course');
    const offer = ok<{ id: string }>(await staff.call('memberships.offers.create', { name: 'Studio membership', items: [{ kind: 'course', id: course.id }] }), 'create the Offer');
    ok(await staff.call('memberships.offers.publish', { id: offer.id }), 'make the Offer available');
    const people = [];
    for (const name of ['Shane', 'Rowan', 'Ari']) {
      const email = name.toLowerCase() + '@studio.example';
      const person = ok<{ id: string }>(await staff.call('contacts.create', { firstName: name, email }), 'create ' + name);
      people.push({ id: person.id, name, email, actor: h.member('Acme', person.id, { signIn: true }).driver('rest') });
    }
    people.sort((a, b) => a.id.localeCompare(b.id));
    const changed = people[0]!;
    const optOut = people[1]!;
    const steady = people[2]!;
    ok(await staff.call('memberships.members.invite', { contactIds: people.map(p => p.id), offerIds: [offer.id] }), 'invite the attendees');
    await engine.settle();
    await engine.stop();
    const start = h.clock.now() + 2 * 86_400_000;
    const event = ok<{ id: string }>(await staff.call('memberships.events.create', { name: 'Open studio morning', offerId: offer.id,
      startsAt: new Date(start).toISOString(), endsAt: new Date(start + 3_600_000).toISOString(), timeZone: 'UTC' }), 'publish the event');
    for (const p of people.toReversed()) ok(await p.actor.call('memberships.events.rsvp', { id: event.id, answer: 'going', reminders: true }), 'reserve a place');
    if (kind === 'cancelled') ok(await staff.call('memberships.events.cancel', { id: event.id }), 'cancel the workshop');
    const subject = (kind === 'cancelled' ? 'Cancelled: ' : 'Reminder: ') + 'Open studio morning';
    const delivered = () => h.fakes.email.sent.filter(mail => mail.subject.includes(subject));
    expect(delivered()).toHaveLength(0);
    const gate = await h.pools.admin.connect();
    const newAddress = 'mira@studio.example';
    let edit: Promise<Outcome> | undefined;
    let due: Promise<unknown> | undefined;
    let withdrawal: Promise<Outcome> | undefined;
    try {
      await gate.query('BEGIN');
      const holder = (await gate.query<{ pid: number }>('SELECT pg_backend_pid() AS pid FROM records WHERE id=$1 FOR UPDATE', [changed.id])).rows[0]!.pid;
      edit = staff.call('contacts.update', { id: changed.id, firstName: 'Mira', email: newAddress });
      await waitForWriters(h, holder, 1);
      due = kind === 'cancelled' ? engine.deploy().then(() => engine.settle()) : engine.advance(86_400_000 + 1000);
      await Promise.race([waitForWriters(h, holder, 2), due]);
      if (kind === 'reminder') {
        withdrawal = optOut.actor.call('memberships.events.rsvp', { id: event.id, answer: 'going', reminders: false });
        await expect.poll(async () => (await h.pools.admin.query<{ reminders: boolean }>(
          'SELECT reminders FROM membership_rsvps WHERE event_id=$1 AND contact_id=$2', [event.id, optOut.id],
        )).rows[0]?.reminders, { timeout: 15_000 }).toBe(false);
      }
    } finally {
      await gate.query('ROLLBACK');
      gate.release();
      if (edit) ok(await edit, 'commit the staff correction');
    }
    if (withdrawal) ok(await withdrawal, 'save the Member’s reminder preference');
    await due;
    await engine.settle();
    await h.dispatch!.settle();
    const expected = [{ name: 'Mira', email: newAddress }, steady, ...(kind === 'cancelled' ? [optOut] : [])];
    expect(delivered().map(mail => mail.to).flat().sort()).toEqual(expected.map(p => p.email).sort());
    for (const person of expected) expect(delivered().find(mail => mail.to.includes(person.email))?.text, person.name).toBeTruthy();
  } finally { await h.close(); }
}, 180_000);
