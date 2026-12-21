// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { newId } from '@mados/shared';
import { afterAll, beforeAll, describe, expect, it } from 'vitest';
import type { Harness, Outcome } from '../src/index.ts';
import {
  ADMIN,
  LONG,
  OWNER,
  TAG,
  bootSendHold,
  burst,
  code,
  conversationOf,
  conversationsOn,
  count,
  deadlockWindow,
  job,
  merge,
  messagesWith,
  newTally,
  offsets,
  ok,
  parked,
  patient,
  queuedOnContact,
  rest,
  said,
  sentOnce,
  whileHeld,
  type Patient,
  type Send,
} from './attack-send-hold.ts';

const tally = newTally();
let h: Harness;
beforeAll(async () => {
  h = await bootSendHold();
}, 10 * 60_000);
afterAll(async () => {
  console.log(`SEND-HOLD-DIRECT ${JSON.stringify(tally)}`);
  await h?.close();
});

let sends = 0;
const marker = () => `hygiene-${TAG}-${++sends}`;

const email =
  (to: { contactId: string } | { conversationId: string }, mark: string): Send =>
  () => {
    tally.calls += 1;
    return sentOnce(h, ADMIN, 'conversations.send', { ...to, channel: 'email', subject: `Your visit ${mark}`, body: `See you on Thursday at 9:00 (${mark}).` });
  };

async function pair(): Promise<{ keep: Patient; gone: Patient; conversation: string }> {
  const keep = await patient(h);
  const gone = await patient(h);
  for (const p of [keep, gone]) ok(await email({ contactId: p.id }, marker())(), `a first email to ${p.firstName}`);
  return { keep, gone, conversation: await conversationOf(h, gone.id) };
}

type Shape = 'merged-away Contact' | 'kept Contact' | "merged-away Contact's conversation";
const SHAPES: readonly Shape[] = ['merged-away Contact', 'kept Contact', "merged-away Contact's conversation"];
const MERGED_AWAY: readonly Shape[] = ['merged-away Contact', "merged-away Contact's conversation"];
const target = (shape: Shape, p: { keep: Patient; gone: Patient; conversation: string }) =>
  shape === 'merged-away Contact' ? { contactId: p.gone.id } : shape === 'kept Contact' ? { contactId: p.keep.id } : { conversationId: p.conversation };

async function landed(p: { keep: Patient; gone: Patient }, mark: string) {
  return { onKept: await messagesWith(h, [p.keep.id], mark), onMerged: await messagesWith(h, [p.gone.id], mark), conversationsOnMerged: await conversationsOn(h, p.gone.id) };
}
const ONCE_ON_KEPT = { onKept: 1, onMerged: 0, conversationsOnMerged: 0 };
const NOWHERE = { onKept: 0, onMerged: 0, conversationsOnMerged: 0 };

describe('1. a send made directly against a merge of its Contact', () => {
  it('with no race: each shape of send goes once (the check every round reads against)', async () => {
    const p = await pair();
    const out: Record<string, unknown> = {};
    for (const shape of SHAPES) {
      const mark = marker();
      const sent = await email(target(shape, p), mark)();
      out[shape] = { sent: code(sent), messages: await messagesWith(h, [p.keep.id, p.gone.id], mark) };
    }
    expect(out).toEqual(Object.fromEntries(SHAPES.map((s) => [s, { sent: 'ok', messages: 1 }])));
  }, LONG);

  it('fired at once with the merge, over rounds and for each shape: the merge applies; the send goes once to the kept Contact, or (naming the merged-away Contact or its conversation, which the merge folds into the kept one) answers not_found and sends nothing; nothing is left on the merged-away Contact; no deadlock broken', async () => {
    const closed = await deadlockWindow(h);
    const seen: Record<string, string[]> = {};
    for (let round = 0; round < 4; round++) {
      for (const shape of SHAPES) {
        const p = await pair();
        const mark = marker();
        const [a = 0, b = 0] = offsets(round);
        const [merged, sent] = (await burst(tally, [merge(h, p.keep.id, p.gone.id), email(target(shape, p), mark)], [a, b])) as [Outcome, Outcome];
        (seen[shape] ??= []).push(code(sent));
        const allowed = MERGED_AWAY.includes(shape) ? ['ok', 'not_found'] : ['ok'];
        expect({ round, shape, merged: code(merged), sent: allowed.includes(code(sent)) ? 'as allowed' : said(sent), landed: await landed(p, mark) }).toEqual({
          round,
          shape,
          merged: 'ok',
          sent: 'as allowed',
          landed: sent.ok ? ONCE_ON_KEPT : NOWHERE,
        });
      }
    }
    tally.natural['direct send fired with a merge'] = JSON.stringify(seen);
    expect({ deadlocks: await closed() }).toEqual({ deadlocks: 0 });
  }, LONG);

  it('driven: the merge parked holding both Contacts and the moved conversation; the send is sent then: it waits for the merge; naming the merged-away Contact or its conversation it answers not_found and sends nothing, otherwise it goes once to the kept Contact; nothing is left on the merged-away Contact; no deadlock broken', async () => {
    const closed = await deadlockWindow(h);
    const out: Record<string, unknown> = {};
    for (const shape of SHAPES) {
      const p = await pair();
      const mark = marker();
      const met = await parked(h, { table: 'conversations', match: { contact_id: p.keep.id } }, merge(h, p.keep.id, p.gone.id), email(target(shape, p), mark));
      out[shape] = { waited: met.waited, merged: code(met.first), sent: code(met.second), landed: await landed(p, mark) };
    }
    expect({ ...out, deadlocks: await closed() }).toEqual({
      'merged-away Contact': { waited: true, merged: 'ok', sent: 'not_found', landed: NOWHERE },
      'kept Contact': { waited: true, merged: 'ok', sent: 'ok', landed: ONCE_ON_KEPT },
      "merged-away Contact's conversation": { waited: true, merged: 'ok', sent: 'not_found', landed: NOWHERE },
      deadlocks: 0,
    });
  }, LONG);

  it('driven: the merge queued on the merged-away Contact first and the send queued behind it: the send waits its turn, then answers as after the merge; no deadlock broken', async () => {
    const closed = await deadlockWindow(h);
    const out: Record<string, unknown> = {};
    for (const shape of SHAPES) {
      const p = await pair();
      const mark = marker();
      const met = await queuedOnContact(h, p.gone.id, merge(h, p.keep.id, p.gone.id), email(target(shape, p), mark));
      out[shape] = { waited: met.waited, merged: code(met.first), sent: code(met.second), landed: await landed(p, mark) };
    }
    expect({ ...out, deadlocks: await closed() }).toEqual({
      'merged-away Contact': { waited: true, merged: 'ok', sent: 'not_found', landed: NOWHERE },
      'kept Contact': { waited: true, merged: 'ok', sent: 'ok', landed: ONCE_ON_KEPT },
      "merged-away Contact's conversation": { waited: true, merged: 'ok', sent: 'not_found', landed: NOWHERE },
      deadlocks: 0,
    });
  }, LONG);

  it('driven: the send parked at its message, holding the merged-away Contact: the merge waits for it; the message goes once and the merge moves it to the kept Contact; no deadlock broken', async () => {
    const closed = await deadlockWindow(h);
    const out: Record<string, unknown> = {};
    for (const shape of ['merged-away Contact', "merged-away Contact's conversation"] as const) {
      const p = await pair();
      const mark = marker();
      const met = await parked(h, { table: 'messages', match: { subject: `Your visit ${mark}` } }, email(target(shape, p), mark), merge(h, p.keep.id, p.gone.id));
      out[shape] = { waited: met.waited, sent: code(met.first), merged: code(met.second), landed: await landed(p, mark) };
    }
    const done = { waited: true, sent: 'ok', merged: 'ok', landed: ONCE_ON_KEPT };
    expect({ ...out, deadlocks: await closed() }).toEqual({ 'merged-away Contact': done, "merged-away Contact's conversation": done, deadlocks: 0 });
  }, LONG);
});

const LINK_JOB = 'memberships.links.send';
const LINK_REQUESTED = 'memberships.link.requested';
const LINK_KIND = 'membership-link';
const PORTAL_PURPOSE = 'informational:portal-access';
const PASSWORD = 'Bayside dental 2026!';

let slug: string | null = null;
async function portal(): Promise<string> {
  if (slug !== null) return slug;
  const admin = rest(h, ADMIN);
  ok(await admin.call('memberships.portal.update', { enabled: true }), 'turning the portal on');
  ok(await admin.call('memberships.portal.publish', {}), 'publishing the portal');
  slug = ok<{ slug: string }>(await admin.call('memberships.portal.get', {}), 'reading the portal').slug;
  return slug;
}

async function newestLink(contactId: string, purpose: string): Promise<{ id: string; sent: boolean }> {
  const row = (
    await h.pools.admin.query<{ id: string; sent_at: Date | null }>('SELECT id, sent_at FROM membership_links WHERE contact_id = $1 AND purpose = $2 ORDER BY created_at DESC, id DESC LIMIT 1', [contactId, purpose])
  ).rows[0];
  if (!row) throw new Error(`no ${purpose} link for ${contactId}`);
  return { id: row.id, sent: row.sent_at !== null };
}

const sendLink =
  (linkId: string): Send =>
  () => {
    tally.calls += 1;
    return job(h, LINK_JOB, { eventId: newId(), type: LINK_REQUESTED, recordKind: LINK_KIND, recordId: linkId });
  };

const portalMessages = (contactId: string) => count(h, 'SELECT count(*)::int AS n FROM messages WHERE contact_id = $1 AND purpose = $2', [contactId, PORTAL_PURPOSE]);

async function emailedSecret(contactId: string): Promise<string | null> {
  const row = (
    await h.pools.admin.query<{ text: string | null; html: string | null }>(
      'SELECT coalesce(e.send_text, e.text) AS text, coalesce(e.send_html, e.html) AS html FROM email_messages e JOIN messages m ON m.id = e.message_id WHERE m.contact_id = $1 AND m.purpose = $2 ORDER BY m.at DESC, m.id DESC LIMIT 1',
      [contactId, PORTAL_PURPOSE],
    )
  ).rows[0];
  return /[?&]link=([A-Za-z0-9_-]+)/.exec(`${row?.text ?? ''} ${row?.html ?? ''}`)?.[1] ?? null;
}

let visitors = 0;
const visitor = () => h.visitor({ address: `198.51.100.${(++visitors % 250) + 1}`, brand: 'Harbor Digital', subAccount: 'Acme' }).driver;

async function invited(): Promise<{ p: Patient; inviteId: string }> {
  await portal();
  const p = await patient(h);
  ok(await rest(h, ADMIN).call('memberships.members.invite', { contactIds: [p.id] }), `inviting ${p.firstName}`);
  return { p, inviteId: (await newestLink(p.id, 'invite')).id };
}

const sentOf = (o: Outcome) => (o.ok ? (o.data as { sent?: boolean; skipped?: string | null }) : null);

describe('3. memberships.links.send takes its Member before the queued link', () => {
  it('with no race: the invite goes once and the job answers sent', async () => {
    const { p, inviteId } = await invited();
    const out = await sendLink(inviteId)();
    expect({ out: code(out), sent: sentOf(out)?.sent, messages: await portalMessages(p.id), link: (await newestLink(p.id, 'invite')).sent }, said(out)).toEqual({ out: 'ok', sent: true, messages: 1, link: true });
  }, LONG);

  it('the Contact held with the lock a merge or an edit takes: the job waits for the Contact and sends the invite once; nothing gives way; no deadlock broken', async () => {
    const closed = await deadlockWindow(h);
    const { p, inviteId } = await invited();
    const held = await whileHeld(h, p.id, sendLink(inviteId));
    expect({ out: code(held.out), sent: sentOf(held.out), answeredWhileHeld: held.answeredWhileHeld, messages: await portalMessages(p.id), deadlocks: await closed() }, said(held.out)).toEqual({
      out: 'ok',
      sent: { linkId: inviteId, sent: true, skipped: null },
      answeredWhileHeld: false,
      messages: 1,
      deadlocks: 0,
    });
  }, LONG);

  it('a real edit (contacts.update) parked at its write and a real merge into the Member parked at its first move, each holding the Contact: the job waits its turn, the invite sent once, never told to try again; the edit and the merge apply; no deadlock broken', async () => {
    const closed = await deadlockWindow(h);
    const out: Record<string, unknown> = {};
    {
      const { p, inviteId } = await invited();
      const met = await parked(h, { table: 'contacts', match: { id: p.id } }, () => rest(h, OWNER).call('contacts.update', { id: p.id, lastName: `${p.lastName}-Vance` }), sendLink(inviteId), 6_000);
      tally.natural['link job against a parked edit: waiting'] = JSON.stringify(met.waiting ?? []);
      out['edit'] = { edited: code(met.first), job: sentOf(met.second)?.sent ?? said(met.second), messages: await portalMessages(p.id) };
    }
    {
      const { p, inviteId } = await invited();
      const other = await patient(h);
      ok(await rest(h, ADMIN).call('records.notes.create', { recordIds: [other.id], body: `Asked about whitening (${TAG}).` }), 'a note on the other patient');
      const met = await parked(h, { table: 'record_note_records', match: { record_id: p.id } }, merge(h, p.id, other.id), sendLink(inviteId), 6_000);
      tally.natural['link job against a parked merge: waiting'] = JSON.stringify(met.waiting ?? []);
      out['merge'] = { merged: code(met.first), job: sentOf(met.second)?.sent ?? said(met.second), messages: await portalMessages(p.id) };
    }
    expect({ ...out, deadlocks: await closed() }).toEqual({
      edit: { edited: 'ok', job: true, messages: 1 },
      merge: { merged: 'ok', job: true, messages: 1 },
      deadlocks: 0,
    });
  }, LONG);

  it('fired at once with an edit of the Member and with a merge of another patient into the Member, over rounds: every call applies, the invite goes once, nothing gives way; no deadlock broken', async () => {
    const closed = await deadlockWindow(h);
    for (let round = 0; round < 4; round++) {
      const { p, inviteId } = await invited();
      const other = round % 2 === 1 ? await patient(h) : null;
      const rival: Send = other === null ? () => rest(h, OWNER).call('contacts.update', { id: p.id, lastName: `${p.lastName}-${round}` }) : merge(h, p.id, other.id);
      const [a = 0, b = 0] = offsets(round);
      const [changed, sent] = (await burst(tally, [rival, sendLink(inviteId)], [a, b])) as [Outcome, Outcome];
      expect({ round, changed: code(changed), sent: sentOf(sent)?.sent ?? said(sent), messages: await portalMessages(p.id) }).toEqual({ round, changed: 'ok', sent: true, messages: 1 });
    }
    expect({ deadlocks: await closed() }).toEqual({ deadlocks: 0 });
  }, LONG);

  describe('a Member who already has a conversation, kept or merged away', () => {
    type Way = 'Member kept' | 'Member merged away';
    const WAYS: readonly Way[] = ['Member kept', 'Member merged away'];
    const RACED: readonly Way[] = ['Member kept'];
    interface Scene {
      inviteId: string;
      keep: Patient;
      gone: Patient;
    }
    async function scene(way: Way): Promise<Scene> {
      const { p, inviteId } = await invited();
      ok(await sentOnce(h, ADMIN, 'conversations.send', { contactId: p.id, channel: 'email', subject: `Welcome to Bayside Dental (${TAG})`, body: 'We look forward to seeing you.' }), `a first email to ${p.firstName}`);
      const other = await patient(h);
      const [keep, gone] = way === 'Member kept' ? [p, other] : [other, p];
      ok(await rest(h, ADMIN).call('records.notes.create', { recordIds: [gone.id], body: `Asked about whitening (${TAG}).` }), 'a note on the patient merged away');
      return { inviteId, keep, gone };
    }
    const shape = async (s: Scene, sent: Outcome, merged: Outcome) => ({
      merged: code(merged),
      job: sentOf(sent)?.sent ?? code(sent),
      onKept: await portalMessages(s.keep.id),
      onMerged: await portalMessages(s.gone.id),
    });
    type Shape = Awaited<ReturnType<typeof shape>>;
    const baseline = new Map<Way, Shape[]>();
    const asBefore = (way: Way, got: Shape) => ((baseline.get(way) ?? []).some((b) => JSON.stringify(b) === JSON.stringify(got)) ? 'as with no race' : got);

    it('with no race, in either order: the job then the merge, and the merge then the job (the shapes the races read against)', async () => {
      for (const way of WAYS) {
        const shapes: Shape[] = [];
        {
          const s = await scene(way);
          const sent = await sendLink(s.inviteId)();
          shapes.push(await shape(s, sent, await merge(h, s.keep.id, s.gone.id)()));
        }
        {
          const s = await scene(way);
          const merged = await merge(h, s.keep.id, s.gone.id)();
          shapes.push(await shape(s, await sendLink(s.inviteId)(), merged));
        }
        baseline.set(way, shapes);
      }
      tally.natural['link job and a merge of a Member with a conversation, no race'] = JSON.stringify([...baseline]);
      expect(Object.fromEntries(baseline)).toEqual({
        'Member kept': [
          { merged: 'ok', job: true, onKept: 1, onMerged: 0 },
          { merged: 'ok', job: true, onKept: 1, onMerged: 0 },
        ],
        'Member merged away': [
          { merged: 'invalid_input', job: true, onKept: 0, onMerged: 1 },
          { merged: 'invalid_input', job: true, onKept: 0, onMerged: 1 },
        ],
      });
    }, LONG);

    it('driven: the merge into the Member parked at its first move, holding both Contacts; the job sent then: it waits for the merge and ends as with no race; no deadlock broken', async () => {
      const closed = await deadlockWindow(h);
      const out: Record<string, unknown> = {};
      for (const way of RACED) {
        const s = await scene(way);
        const met = await parked(h, { table: 'record_note_records', match: { record_id: s.keep.id } }, merge(h, s.keep.id, s.gone.id), sendLink(s.inviteId), 6_000);
        tally.natural[`link job against a parked merge, ${way}: waiting`] = JSON.stringify(met.waiting ?? []);
        out[way] = asBefore(way, await shape(s, met.second, met.first));
      }
      expect({ ...out, deadlocks: await closed() }).toEqual({ 'Member kept': 'as with no race', deadlocks: 0 });
    }, LONG);

    it('fired at once with the merge into the Member, over rounds: both end as with no race in one order or the other, nothing gives way; no deadlock broken', async () => {
      const closed = await deadlockWindow(h);
      for (let round = 0; round < 6; round++) {
        for (const way of RACED) {
          const s = await scene(way);
          const [a = 0, b = 0] = offsets(round);
          const [merged, sent] = (await burst(tally, [merge(h, s.keep.id, s.gone.id), sendLink(s.inviteId)], [a, b])) as [Outcome, Outcome];
          expect({ round, way, shape: asBefore(way, await shape(s, sent, merged)) }).toEqual({ round, way, shape: 'as with no race' });
        }
      }
      expect({ deadlocks: await closed() }).toEqual({ deadlocks: 0 });
    }, LONG);
  });
});

describe("6. a visitor's ask for a sign-in link on the Client portal, sent nested by Memberships' job", () => {
  async function member(): Promise<Patient> {
    const { p, inviteId } = await invited();
    ok(await sendLink(inviteId)(), 'sending the invite');
    const secret = await emailedSecret(p.id);
    if (secret === null) throw new Error(`no invite link emailed to ${p.email}`);
    ok(await visitor().call('memberships.auth.sign-in', { portal: await portal(), link: secret, newPassword: PASSWORD }), `${p.firstName} opening the invite`);
    return p;
  }

  async function asks(p: Patient): Promise<{ answer: Outcome; linkId: string }> {
    const answer = await visitor().call('memberships.auth.magic-link', { portal: await portal(), email: p.email });
    return { answer, linkId: (await newestLink(p.id, 'sign-in')).id };
  }

  async function opens(p: Patient): Promise<string> {
    const secret = await emailedSecret(p.id);
    if (secret === null) return 'no link emailed';
    const out = await visitor().call('memberships.auth.sign-in', { portal: await portal(), link: secret });
    return out.ok ? String((out.data as { signedIn?: boolean }).signedIn) : said(out);
  }

  it("the Contact free, held with a merge's or an edit's lock, or edited at once: the ask answers requested, the job answers sent after the Contact is released, one sign-in link goes and it signs the Member in; no deadlock broken", async () => {
    const closed = await deadlockWindow(h);
    const out: Record<string, unknown> = {};
    {
      const p = await member();
      const before = await portalMessages(p.id);
      const { answer, linkId } = await asks(p);
      const sent = await sendLink(linkId)();
      out['free'] = { asked: code(answer), sent: sentOf(sent)?.sent ?? said(sent), links: (await portalMessages(p.id)) - before, signsIn: await opens(p) };
    }
    {
      const p = await member();
      const before = await portalMessages(p.id);
      const { answer, linkId } = await asks(p);
      const held = await whileHeld(h, p.id, sendLink(linkId));
      out['held'] = { asked: code(answer), sent: sentOf(held.out)?.sent ?? said(held.out), answeredWhileHeld: held.answeredWhileHeld, links: (await portalMessages(p.id)) - before, signsIn: await opens(p) };
    }
    {
      const p = await member();
      const before = await portalMessages(p.id);
      const { answer, linkId } = await asks(p);
      const [edited, sent] = (await burst(tally, [() => rest(h, OWNER).call('contacts.update', { id: p.id, lastName: `${p.lastName}-Okafor` }), sendLink(linkId)])) as [Outcome, Outcome];
      out['edited at once'] = { asked: code(answer), edited: code(edited), sent: sentOf(sent)?.sent ?? said(sent), links: (await portalMessages(p.id)) - before, signsIn: await opens(p) };
    }
    expect({ ...out, deadlocks: await closed() }).toEqual({
      free: { asked: 'ok', sent: true, links: 1, signsIn: 'true' },
      held: { asked: 'ok', sent: true, answeredWhileHeld: false, links: 1, signsIn: 'true' },
      'edited at once': { asked: 'ok', edited: 'ok', sent: true, links: 1, signsIn: 'true' },
      deadlocks: 0,
    });
  }, LONG);
});
