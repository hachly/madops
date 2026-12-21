// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { randomUUID } from 'node:crypto';
import { afterAll, beforeAll, describe, expect, it } from 'vitest';
import type { Driver, Harness } from '../src/index.ts';
import { buy, placedSince, type Bought } from './attack-phone.ts';
import { OWNER, STAFF_ACTIONS, bootRecords, code, ok, rest } from './attack-records.ts';
import { EVER } from './attack-reporting.ts';

let h: Harness;
beforeAll(async () => {
  h = await bootRecords({ engine: true });
}, 10 * 60_000);
afterAll(async () => {
  await h?.close();
});

const tag = () => randomUUID().slice(0, 8);
const ADMIN = 'Acme Admin';

async function withRole<T>(who: string, input: Record<string, unknown>, fn: () => Promise<T>): Promise<T> {
  const role = ok<{ id: string }>(await rest(h, OWNER, null).call('roles.create', { name: `Leftovers ${tag()}`, ...input }), 'the Owner makes a Role');
  await h.roles.assign(await h.tenant(OWNER, null), h.world.user(who).id, { roleId: role.id });
  try {
    return await fn();
  } finally {
    await h.roles.assign(await h.tenant(OWNER, null), h.world.user(who).id, { builtIn: 'user' });
  }
}

async function until<T>(read: () => Promise<T | null> | T | null, what: string): Promise<T> {
  const end = Date.now() + 20_000;
  for (;;) {
    await h.engine?.settle();
    const found = await read();
    if (found !== null) return found;
    if (Date.now() > end) throw new Error(`timed out waiting for ${what}`);
    await new Promise((resolve) => setTimeout(resolve, 250));
  }
}

let voice: Bought | null = null;
async function voiceNumber(): Promise<Bought> {
  if (voice) return voice;
  ok(await rest(h, OWNER, null).call('wallet.topups.create', { amount: { amountMicros: 100_000_000, currency: 'USD' } }), 'the Owner tops up the Wallet');
  voice = await buy(h, 'Acme');
  return voice;
}

describe("an Enrollment's started entry, read by a User whose Role hides what the trigger handed the workflow", () => {
  it("regression: a User whose Role hides email reads neither the old nor the new email from an Enrollment a field change started", async () => {
    const t = tag();
    const before = `before-${t}@private.example`;
    const after = `after-${t}@private.example`;
    const admin = rest(h, ADMIN, 'Acme');
    const contact = ok<{ id: string }>(await admin.call('contacts.create', { firstName: `Moved ${t}`, email: before }), 'the Admin adds a Contact');
    const start = `note${t}`;
    const definition = {
      format: 1,
      triggers: [{ id: `email${t}`, kind: 'record.field-changed', options: { field: 'email' }, filter: null, start }],
      steps: [{ id: start, kind: 'note', body: 'Email changed', next: null }],
      settings: {},
    };
    const wf = ok<{ id: string }>(await admin.call('workflows.create', { name: `Email changes ${t}`, type: 'marketing', from: definition }), 'the Admin makes a workflow on email changes');
    ok(await admin.call('workflows.publish', { id: wf.id }), 'the Admin publishes it');
    ok(await admin.call('contacts.update', { id: contact.id, email: after }), "the Admin changes the Contact's email");
    const enrollmentId = await until(async () => {
      const out = ok<{ enrollments: { id: string; record: { id: string } | null }[] }>(await admin.call('workflows.enrollments.list', { workflowId: wf.id }), 'the Admin lists its Enrollments');
      return out.enrollments.find((e) => e.record?.id === contact.id)?.id ?? null;
    }, "the Contact's Enrollment");
    const adminRead = JSON.stringify(ok(await admin.call('workflows.enrollments.get', { id: enrollmentId }), 'the Admin reads the Enrollment'));
    expect(adminRead.includes(after), "guard: the Admin's read of the Enrollment holds the new email").toBe(true);
    await withRole('Kim', { rights: { contacts: [...STAFF_ACTIONS], workflows: ['view'] }, hiddenFields: ['email'] }, async () => {
      const kim = rest(h, 'Kim', 'Acme');
      const read = JSON.stringify(ok(await kim.call('contacts.get', { id: contact.id }), 'Kim reads the Contact'));
      expect({ name: read.includes(`Moved ${t}`), before: read.includes(before), after: read.includes(after) }, "guard: Kim's own read of the Contact").toEqual({ name: true, before: false, after: false });
      const seen: Record<string, { before: boolean; after: boolean }> = {};
      for (const [tool, input] of [
        ['workflows.enrollments.get', { id: enrollmentId }],
        ['workflows.enrollments.list', { workflowId: wf.id }],
        ['workflows.logs.list', { workflowId: wf.id, enrollmentId }],
      ] as const) {
        const text = JSON.stringify(ok(await kim.call(tool, input), `Kim calls ${tool}`));
        expect(text.includes(enrollmentId) || tool === 'workflows.enrollments.get', `guard: ${tool} answers about the Enrollment`).toBe(true);
        seen[tool] = { before: text.includes(before), after: text.includes(after) };
      }
      const none = { before: false, after: false };
      expect(seen, 'the hidden emails in what Kim reads of the Enrollment').toEqual({ 'workflows.enrollments.get': none, 'workflows.enrollments.list': none, 'workflows.logs.list': none });
    });
  }, 180_000);
});

describe('the Notifications mailer, to a User whose Role shows only the Records assigned to them', () => {
  it("regression: a User on 'assigned to me only' is emailed nothing that names a Contact not assigned to them", async () => {
    const t = tag();
    const name = `Unassigned${t}`;
    const contact = ok<{ id: string }>(await rest(h, ADMIN, 'Acme').call('contacts.create', { firstName: name, lastName: 'Person' }), 'the Admin adds a Contact assigned to nobody');
    const kimUser = h.world.user('Kim');
    await withRole('Kim', { rights: { contacts: [...STAFF_ACTIONS] }, onlyAssigned: true }, async () => {
      const kim: Driver = rest(h, 'Kim', 'Acme');
      expect(code(await kim.call('contacts.get', { id: contact.id })), "guard: Kim's contacts.get").toBe('not_found');
      ok(await kim.call('notifications.preferences.set', { choices: [{ kind: 'workflow', email: true, inApp: true }] }), 'Kim chooses workflow Notifications by email');
      const mark = h.fakes.email.sent.length;
      const sent = ok<{ notifications: { userId: string; id: string }[] }>(
        await rest(h, ADMIN, 'Acme').call('notifications.send', { userIds: [kimUser.id], kind: 'workflow', title: 'Call {about} back', body: 'They asked for a call.', recordId: contact.id }),
        'the Admin sends Kim a Notification about the Contact',
      );
      const notificationId = sent.notifications[0]?.id;
      const listed = ok<{ notifications: { id: string; title: string; recordId: string | null }[] }>(await kim.call('notifications.list', {}), 'Kim lists her Notifications');
      const mine = listed.notifications.find((n) => n.id === notificationId);
      expect({ listed: mine !== undefined, named: JSON.stringify(mine ?? {}).includes(name) }, "guard: Kim's notifications.list").toEqual({ listed: false, named: false });
      const marker = `Marker ${t}`;
      ok(await rest(h, ADMIN, 'Acme').call('notifications.send', { userIds: [kimUser.id], kind: 'workflow', title: marker, body: 'Nothing to see.' }), 'the Admin sends Kim a second Notification');
      const toKim = () => h.fakes.email.sent.slice(mark).filter((m) => m.to.some((to) => to.toLowerCase() === kimUser.email.toLowerCase()));
      await until(() => (toKim().some((m) => m.subject.includes(marker)) ? true : null), "Kim's email of the second Notification");
      const named = toKim()
        .map((m) => `${m.subject}\n${m.text ?? ''}\n${m.html ?? ''}`)
        .filter((text) => text.includes(name));
      expect(named, "Kim's emails naming the Contact").toEqual([]);
    });
  }, 180_000);
});

describe('the Records behind a figure, read by a User whose Role hides email', () => {
  it('regression: a User whose Role hides email reads no email as the name of a nameless Contact behind a figure', async () => {
    const t = tag();
    const address = `nameless-${t}@private.example`;
    const label = `behind${t}`;
    const admin = rest(h, ADMIN, 'Acme');
    const contact = ok<{ id: string }>(await admin.call('contacts.create', { email: address, tags: [label] }), 'the Admin adds a Contact with an email and no name');
    const filter = { field: 'tags', op: 'is', value: label };
    const board = ok<{ id: string; widgets: { id: string }[] }>(
      await admin.call('dashboards.create', { name: `Behind ${t}`, widgets: [{ type: 'number', title: 'New', metric: 'contacts.new', period: EVER, filter }] }),
      'the Admin makes a dashboard counting it',
    );
    ok(await admin.call('dashboards.share', { id: board.id, wholeSubAccount: 'view' }), 'the Admin shares it');
    await withRole('Kim', { rights: { contacts: [...STAFF_ACTIONS], reporting: ['view'] }, hiddenFields: ['email'] }, async () => {
      const kim = rest(h, 'Kim', 'Acme');
      const read = JSON.stringify(ok(await kim.call('contacts.get', { id: contact.id }), 'Kim reads the Contact'));
      expect(read.includes(address), "guard: Kim's own read of the Contact holds its email").toBe(false);
      const seen: Record<string, boolean> = {};
      for (const [what, input] of [
        ['a Metric', { metric: 'contacts.new', period: EVER, filter }],
        ['a dashboard widget', { dashboardId: board.id, widgetId: board.widgets[0]?.id }],
      ] as const) {
        const out = ok<{ records: { id: string; name: string }[] }>(await kim.call('metrics.records', input), `Kim lists the Records behind ${what}`);
        expect(out.records.map((r) => r.id), `guard: the Records behind ${what}`).toContain(contact.id);
        seen[what] = JSON.stringify(out).includes(address);
      }
      expect(seen, 'the hidden email in what Kim reads of the Records behind each figure').toEqual({ 'a Metric': false, 'a dashboard widget': false });
    });
  }, 180_000);
});

describe("a failed voicemail drop's reason, read by a User whose Role hides email", () => {
  it("regression: a User whose Role hides email reads no email in a failed drop's reason", async () => {
    const t = tag();
    const address = `phoneless-${t}@private.example`;
    await voiceNumber();
    const recording = ok<{ id: string }>(await rest(h, OWNER, 'Acme').call('voicemail-drops.recordings.create', { name: `Offer ${t}`, script: 'Hi, this is Acme with our spring offer.' }), 'the Owner saves a drop recording');
    const admin = rest(h, ADMIN, 'Acme');
    const contact = ok<{ id: string }>(await admin.call('contacts.create', { email: address }), 'the Admin adds a Contact with an email, no name and no phone');
    const drop = ok<{ id: string; status: string }>(await admin.call('voicemail-drops.send', { contactId: contact.id, recordingId: recording.id }), 'the Admin leaves the Contact a drop');
    expect(drop.status, 'guard: the drop').toBe('failed');
    await withRole('Kim', { rights: { contacts: [...STAFF_ACTIONS], conversations: ['view'] }, hiddenFields: ['email'] }, async () => {
      const kim = rest(h, 'Kim', 'Acme');
      const read = JSON.stringify(ok(await kim.call('contacts.get', { id: contact.id }), 'Kim reads the Contact'));
      expect(read.includes(address), "guard: Kim's own read of the Contact holds its email").toBe(false);
      const log = JSON.stringify(ok(await kim.call('activity-log.list', { recordId: drop.id }), "Kim reads the drop's history"));
      expect(log.includes('has no phone number'), "guard: Kim's read of the drop's history holds its reason").toBe(true);
      expect(log.includes(address), "the hidden email in Kim's read of the drop's history").toBe(false);
    });
  }, 180_000);
});

describe("a workflow run's Activity log entry, read by a User whose Role hides what the trigger handed the workflow", () => {
  it('regression: a User whose Role hides email reads neither the old nor the new email in the Activity log of an Enrollment a field change started', async () => {
    const t = tag();
    const before = `was-${t}@private.example`;
    const after = `now-${t}@private.example`;
    const admin = rest(h, ADMIN, 'Acme');
    const contact = ok<{ id: string }>(await admin.call('contacts.create', { firstName: `Logged ${t}`, email: before }), 'the Admin adds a Contact');
    const start = `note${t}`;
    const definition = {
      format: 1,
      triggers: [{ id: `email${t}`, kind: 'record.field-changed', options: { field: 'email' }, filter: null, start }],
      steps: [{ id: start, kind: 'note', body: 'Email changed', next: null }],
      settings: {},
    };
    const wf = ok<{ id: string }>(await admin.call('workflows.create', { name: `Logged changes ${t}`, type: 'marketing', from: definition }), 'the Admin makes a workflow on email changes');
    ok(await admin.call('workflows.publish', { id: wf.id }), 'the Admin publishes it');
    ok(await admin.call('contacts.update', { id: contact.id, email: after }), "the Admin changes the Contact's email");
    const enrollmentId = await until(async () => {
      const out = ok<{ enrollments: { id: string; record: { id: string } | null }[] }>(await admin.call('workflows.enrollments.list', { workflowId: wf.id }), 'the Admin lists its Enrollments');
      return out.enrollments.find((e) => e.record?.id === contact.id)?.id ?? null;
    }, "the Contact's Enrollment");
    await until(async () => (JSON.stringify(ok(await admin.call('activity-log.list', { recordId: enrollmentId }), "the Admin reads the Enrollment's history")).includes(after) ? true : null), "the Enrollment's Activity log line");
    await withRole('Kim', { rights: { contacts: [...STAFF_ACTIONS], workflows: ['view'], settings: ['view', 'manage-settings'] }, hiddenFields: ['email'] }, async () => {
      const kim = rest(h, 'Kim', 'Acme');
      const read = JSON.stringify(ok(await kim.call('contacts.get', { id: contact.id }), 'Kim reads the Contact'));
      expect({ name: read.includes(`Logged ${t}`), before: read.includes(before), after: read.includes(after) }, "guard: Kim's own read of the Contact").toEqual({ name: true, before: false, after: false });
      type Entries = { entries: { lines: { recordKind: string; recordId: string }[] }[] };
      const seen: Record<string, { before: boolean; after: boolean }> = {};
      for (const [what, input] of [
        ["the Enrollment's history", { recordId: enrollmentId }],
        ['the whole log', { limit: 200 }],
      ] as const) {
        const out = ok<Entries>(await kim.call('activity-log.list', input), `Kim reads ${what}`);
        const mine = out.entries.filter((e) => e.lines.some((l) => l.recordKind === 'workflow-enrollment' && l.recordId === enrollmentId));
        expect(mine.length > 0, `guard: Kim's read of ${what} holds the Enrollment's line`).toBe(true);
        const text = JSON.stringify(mine);
        seen[what] = { before: text.includes(before), after: text.includes(after) };
      }
      const none = { before: false, after: false };
      expect(seen, "the hidden emails in Kim's reads of the Enrollment's Activity log lines").toEqual({ "the Enrollment's history": none, 'the whole log': none });
    });
  }, 180_000);
});

describe("a followed Contact's change, told to a follower whose Role hides email", () => {
  it("regression: a follower whose Role hides email is told the Contact's new email neither in notifications.list nor by email", async () => {
    const t = tag();
    const after = `followed-${t}@private.example`;
    const admin = rest(h, ADMIN, 'Acme');
    const contact = ok<{ id: string }>(await admin.call('contacts.create', { firstName: `Followed ${t}`, email: `first-${t}@private.example` }), 'the Admin adds a Contact');
    const kimUser = h.world.user('Kim');
    await withRole('Kim', { rights: { contacts: [...STAFF_ACTIONS] }, hiddenFields: ['email'] }, async () => {
      const kim = rest(h, 'Kim', 'Acme');
      ok(await admin.call('records.followers.add', { recordId: contact.id, userIds: [kimUser.id] }), 'Kim follows the Contact');
      const read = JSON.stringify(ok(await kim.call('contacts.get', { id: contact.id }), 'Kim reads the Contact'));
      expect({ name: read.includes(`Followed ${t}`), email: read.includes('@private.example') }, "guard: Kim's own read of the Contact").toEqual({ name: true, email: false });
      ok(
        await kim.call('notifications.preferences.set', { choices: [{ kind: 'record.changed', email: true, inApp: true }, { kind: 'workflow', email: true, inApp: true }] }),
        'Kim chooses change and workflow Notifications by email',
      );
      const mark = h.fakes.email.sent.length;
      ok(await admin.call('contacts.update', { id: contact.id, firstName: `Renamed ${t}`, email: after }), "the Admin changes the Contact's name and email");
      const told = await until(async () => {
        const listed = ok<{ notifications: { kind: string; recordId: string | null; title: string; body: string }[] }>(await kim.call('notifications.list', {}), 'Kim lists her Notifications');
        return listed.notifications.find((n) => n.kind === 'record.changed' && n.recordId === contact.id) ?? null;
      }, "Kim's Notification of the change");
      const marker = `Marker ${t}`;
      ok(await admin.call('notifications.send', { userIds: [kimUser.id], kind: 'workflow', title: marker, body: 'Nothing to see.' }), 'the Admin sends Kim a second Notification');
      const toKim = () => h.fakes.email.sent.slice(mark).filter((m) => m.to.some((to) => to.toLowerCase() === kimUser.email.toLowerCase()));
      await until(() => (toKim().some((m) => m.subject.includes(marker)) ? true : null), "Kim's email of the second Notification");
      const emailed = toKim().some((m) => `${m.subject}\n${m.text ?? ''}\n${m.html ?? ''}`.includes(after));
      expect({ listed: JSON.stringify(told).includes(after), emailed }, 'the hidden new email in what Kim is told of the change').toEqual({ listed: false, emailed: false });
    });
  }, 180_000);
});

describe("a webinar registration's Activity log line, read by a User whose Role hides email", () => {
  it("regression: a User whose Role hides email reads no registrant's email in a webinar registration's Activity log line", async () => {
    const t = tag();
    const address = `registrant-${t}@private.example`;
    const admin = rest(h, ADMIN, 'Acme');
    const at = new Date(Math.ceil((h.clock.now() + 3 * 86_400_000) / 60_000) * 60_000).toISOString();
    const made = ok<{ project: { id: string }; webinarId: string; sessions: { id: string }[] }>(
      await admin.call('sites.webinars.create', { name: `Clinic ${t}`, sessions: [{ startsAt: at, recurrence: null, mode: 'live' }] }),
      'the Admin makes a webinar',
    );
    ok(await admin.call('sites.projects.publish', { id: made.project.id }), 'the Admin publishes it');
    const registered = ok<{ registrantId: string }>(
      await h.anonymous('Harbor Digital', 'Acme').driver('rest').call('sites.webinars.register', { webinarId: made.webinarId, sessionId: made.sessions[0]?.id, startsAt: at, email: address }),
      'a visitor registers',
    );
    const listed = ok<{ registrants: { contactId: string | null; email: string | null }[] }>(await admin.call('sites.webinars.registrants.list', { webinarId: made.webinarId }), 'the Admin lists the registrants');
    const contactId = listed.registrants.find((r) => r.email === address)?.contactId ?? null;
    expect(contactId, "guard: the registrant's Contact").not.toBeNull();
    await withRole('Kim', { rights: { contacts: [...STAFF_ACTIONS], sites: ['view'], settings: ['view', 'manage-settings'] }, hiddenFields: ['email'] }, async () => {
      const kim = rest(h, 'Kim', 'Acme');
      const read = JSON.stringify(ok(await kim.call('contacts.get', { id: contactId }), 'Kim reads the Contact'));
      expect(read.includes(address), "guard: Kim's own read of the Contact holds its email").toBe(false);
      const log = ok<{ entries: { lines: { recordId: string }[] }[] }>(await kim.call('activity-log.list', { recordId: registered.registrantId }), "Kim reads the registration's history");
      expect(log.entries.some((e) => e.lines.some((l) => l.recordId === registered.registrantId)), "guard: Kim's read of the registration's history holds its line").toBe(true);
      expect(JSON.stringify(log).includes(address), "the hidden email in Kim's read of the registration's history").toBe(false);
    });
  }, 180_000);
});

describe("an outbound call's Activity log lines, read by a User whose Role hides phone", () => {
  it("regression: a User whose Role hides phone reads no Contact's number in a call's Activity log", async () => {
    const t = tag();
    const phone = `+1202555${String(1000 + Math.floor(Math.random() * 9000))}`;
    const number = await voiceNumber();
    const admin = rest(h, ADMIN, 'Acme');
    const contact = ok<{ id: string }>(await admin.call('contacts.create', { firstName: `Called ${t}`, phone }), 'the Admin adds a Contact with a phone');
    const mark = h.fakes.voice.calls.length;
    const placed = ok<{ id: string; status: string }>(await admin.call('calls.start', { contactId: contact.id, channelAccountId: number.id }), 'the Admin calls the Contact');
    expect(placed.status, 'guard: the call').not.toBe('blocked');
    const dialled = placedSince(h, mark);
    await h.fakes.voice.answer(dialled.id);
    await h.fakes.voice.hangup(dialled.id);
    await withRole('Kim', { rights: { contacts: [...STAFF_ACTIONS], conversations: ['view'], phone: ['view'], settings: ['view', 'manage-settings'] }, hiddenFields: ['phone'] }, async () => {
      const kim = rest(h, 'Kim', 'Acme');
      const read = JSON.stringify(ok(await kim.call('contacts.get', { id: contact.id }), 'Kim reads the Contact'));
      expect({ name: read.includes(`Called ${t}`), phone: read.includes(phone.slice(2)) }, "guard: Kim's own read of the Contact").toEqual({ name: true, phone: false });
      const log = ok<{ entries: { lines: { recordId: string }[] }[] }>(await kim.call('activity-log.list', { recordId: placed.id }), "Kim reads the call's history");
      expect(log.entries.some((e) => e.lines.some((l) => l.recordId === placed.id)), "guard: Kim's read of the call's history holds its lines").toBe(true);
      expect(JSON.stringify(log).includes(phone.slice(2)), "the hidden phone in Kim's read of the call's history").toBe(false);
    });
  }, 180_000);
});
