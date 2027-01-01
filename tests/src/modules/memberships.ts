// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { randomBytes, randomUUID, scryptSync, timingSafeEqual } from 'node:crypto';
import { defineHarnessModule, type ObjectMakerContext } from './define.ts';
import { moduleTools } from '../rust-tools.ts';
import { bridgeMethods } from '../rust-server.ts';
import { readyPaymentAccount } from './payments.ts';
import type { Harness } from '../boot.ts';
import { hashable, signIn } from '../sign-in.ts';

export const MEDIA_ORIGIN = 'https://media.mados-cdn.test';

async function publishedCourse({ call }: ObjectMakerContext): Promise<{ courseId: string; lessonId: string }> {
  const course = await call('memberships.courses.create', { name: 'Yoga basics', modules: [{ name: 'Start here', lessons: [{ name: 'Welcome', kind: 'text', body: 'Hello' }] }] });
  await call('memberships.courses.publish', { id: course['id'] });
  const modules = course['modules'] as { lessons: { id: string }[] }[];
  return { courseId: String(course['id']), lessonId: modules[0]?.lessons[0]?.id ?? '' };
}

async function publishedOffer(context: ObjectMakerContext): Promise<string> {
  const { courseId } = await publishedCourse(context);
  const offer = await context.call('memberships.offers.create', { name: 'Gold', items: [{ kind: 'course', id: courseId }] });
  await context.call('memberships.offers.publish', { id: offer['id'] });
  return String(offer['id']);
}

async function paidOffer(context: ObjectMakerContext, ready: (context: ObjectMakerContext) => Promise<void>): Promise<string> {
  await ready(context);
  const { courseId } = await publishedCourse(context);
  const offer = await context.call('memberships.offers.create', {
    name: 'Gold',
    items: [{ kind: 'course', id: courseId }],
    plans: [{ amount: { amountMicros: 49_000_000, currency: 'USD' }, recurring: { interval: 'month', every: 1 } }],
  });
  await context.call('memberships.offers.publish', { id: offer['id'] });
  return String(offer['id']);
}

async function plan(context: ObjectMakerContext): Promise<string> {
  const { courseId } = await publishedCourse(context);
  const amount = (n: number) => ({ amountMicros: n * 1_000_000, currency: 'USD' });
  const offer = await context.call('memberships.offers.create', {
    name: 'Gold',
    items: [{ kind: 'course', id: courseId }],
    plans: [
      { amount: amount(49), recurring: { interval: 'month', every: 1 } },
      { amount: amount(490), recurring: { interval: 'year', every: 1 } },
    ],
  });
  await context.call('memberships.offers.publish', { id: offer['id'] });
  return String((offer['plans'] as { id: string }[])[0]?.id);
}

let people = 0;
async function contact({ call }: ObjectMakerContext): Promise<string> {
  people += 1;
  const made = await call('contacts.create', { firstName: 'Ada', lastName: `Member ${people}`, email: `ada.member.${people}.${randomBytes(4).toString('hex')}@example.com` });
  return String(made['id']);
}

let groups = 0;
async function community({ call }: ObjectMakerContext): Promise<{ id: string; general: string }> {
  groups += 1;
  const made = await call('memberships.communities.create', { name: `Studio ${groups} ${randomBytes(3).toString('hex')}`, joinPolicy: 'request', questions: ['Why do you want to join?'] });
  return { id: String(made['id']), general: String((made['channels'] as { id: string }[])[0]?.id) };
}

async function member(context: ObjectMakerContext): Promise<string> {
  const id = await contact(context);
  await context.call('memberships.members.invite', { contactIds: [id] });
  return id;
}

const channelOffers = new Map<string, string>();

async function privateChannel(context: ObjectMakerContext): Promise<string> {
  const group = await community(context);
  const made = await context.call('memberships.channels.create', { communityId: group.id, name: 'Coaches', kind: 'private' });
  const offer = await context.call('memberships.offers.create', { name: 'Studio pass', items: [{ kind: 'community', id: group.id }] });
  await context.call('memberships.offers.publish', { id: offer['id'] });
  channelOffers.set(String(made['id']), String(offer['id']));
  return String(made['id']);
}

async function channelGroupMember(context: ObjectMakerContext): Promise<string> {
  const channelId = context.made['channelId'];
  const offerId = typeof channelId === 'string' ? channelOffers.get(channelId) : undefined;
  const id = await contact(context);
  await context.call('memberships.members.invite', { contactIds: [id], ...(offerId === undefined ? {} : { offerIds: [offerId] }) });
  return id;
}

function memberPasswords(harness: () => Harness) {
  const people = new Map<string, { subject: string; salt: Buffer; hash: Buffer }>();
  const key = (portal: { portalId: string }, email: string) => `${portal.portalId}\n${email.trim().toLowerCase()}`;
  const hash = (password: string, salt: Buffer) => scryptSync(password, salt, 32);
  const passedUntil = new Map<string, number>();
  const HOLD_MS = 60_000;
  return {
    setPassword(portal: { portalId: string }, email: string, password: string) {
      const was = people.get(key(portal, email));
      const salt = randomBytes(16);
      const subject = was?.subject ?? `portal-member-${randomUUID()}`;
      people.set(key(portal, email), { subject, salt, hash: hash(hashable(password), salt) });
      return Promise.resolve({ subject });
    },
    checkPassword(portal: { portalId: string }, email: string, password: string) {
      const person = people.get(key(portal, email));
      if (!person) return Promise.resolve(null);
      const passed = timingSafeEqual(person.hash, hash(password, person.salt));
      if (passed) passedUntil.set(key(portal, email), harness().clock.now() + HOLD_MS);
      return Promise.resolve(passed ? person.subject : null);
    },
    async finishSignIn(portal: { accountId: string; portalId: string; brandId: string }, authRequest: string, email: string, proof?: 'link') {
      const person = people.get(key(portal, email));
      if (!person) return null;
      if (proof !== 'link' && (passedUntil.get(key(portal, email)) ?? 0) <= harness().clock.now()) return null;
      passedUntil.delete(key(portal, email));
      return signIn(harness()).finishMemberSignIn(authRequest, { accountId: portal.accountId, brandId: portal.brandId, subject: person.subject });
    },
    endSessions(_account: { accountId: string }, subject: string) {
      harness().provider.revokeSubject({ subject });
      return Promise.resolve();
    },
  };
}

async function certificate(context: ObjectMakerContext): Promise<string> {
  const template = await context.call('memberships.certificates.templates.update', { name: 'Graduate', title: 'Graduate', body: 'Well done' });
  const contactId = await member(context);
  const issued = await context.call('memberships.certificates.issue', { templateId: template['id'], contactIds: [contactId] });
  return String((issued['certificates'] as { id: string }[])[0]?.id);
}

export default defineHarnessModule({
  name: 'memberships',
  after: ['records'],
  compose({ pools, fakes, harness, rust }) {
    const report = async (context: ObjectMakerContext): Promise<string> => {
      const sub = harness().world.subAccounts.find((s) => s.id === context.subAccountId);
      if (!sub) throw new Error('a report is made in a Sub-account');
      await context.call('memberships.portal.publish', {});
      const group = await community(context);
      const contactId = await member(context);
      await context.call('memberships.join-requests.decide', { communityId: group.id, contactId, approve: true });
      const post = await context.call('memberships.posts.create', { channelId: group.general, body: 'Welcome, everyone' });
      const filed = await harness().member(sub.name, contactId).driver('internal').call('memberships.reports.create', { postId: post['id'], reason: 'spam' });
      if (!filed.ok) throw new Error(`the Member's report was refused: ${filed.error.message}`);
      return String((filed.data as { id: string }).id);
    };
    const handedIn = async (context: ObjectMakerContext, lesson: Record<string, unknown>, work: Record<string, unknown>): Promise<string> => {
      const sub = harness().world.subAccounts.find((s) => s.id === context.subAccountId);
      if (!sub) throw new Error('a lesson is handed in inside a Sub-account');
      await context.call('memberships.portal.publish', {});
      const course = await context.call('memberships.courses.create', { name: 'Essays', modules: [{ name: 'Write', lessons: [lesson] }] });
      await context.call('memberships.courses.publish', { id: course['id'] });
      const lessonId = (course['modules'] as { lessons: { id: string }[] }[])[0]?.lessons[0]?.id ?? '';
      const offer = await context.call('memberships.offers.create', { name: 'Essays', items: [{ kind: 'course', id: course['id'] }] });
      await context.call('memberships.offers.publish', { id: offer['id'] });
      const contactId = await member(context);
      await context.call('memberships.entitlements.grant', { offerId: offer['id'], contactIds: [contactId] });
      const learner = harness().member(sub.name, contactId).driver('internal');
      const opened = await learner.call('memberships.lessons.start', { lessonId });
      if (!opened.ok) throw new Error(`the Member could not open the lesson: ${opened.error.message}`);
      const sent = await learner.call('memberships.assessments.submit', { lessonId, ...work });
      if (!sent.ok) throw new Error(`the Member's work was refused: ${sent.error.message}`);
      return String((sent.data as { id: string }).id);
    };
    const recorded = new Set<string>();
    const rooms = {
      createRoom: (name: string, metadata?: Record<string, string>) => fakes.roomsProvider.createRoom(name, metadata),
      token: fakes.roomsProvider.token.bind(fakes.roomsProvider),
      recording: async (room: string, on: boolean) => {
        if (on) recorded.add(room);
        await fakes.roomsProvider.recording(room, on);
      },
      close: (room: string) => fakes.roomsProvider.close(room),
      recordingFile: (room: string) => Promise.resolve(recorded.has(room) ? Buffer.concat([Buffer.from([0, 0, 0, 0x18]), Buffer.from('ftypmp42'), Buffer.alloc(64)]) : null),
    };
    const passwords = memberPasswords(harness);
    bridgeMethods((route, handler) => rust.bridge(route, handler), 'fakes/memberships/passwords', passwords, ['setPassword', 'checkPassword', 'finishSignIn', 'endSessions']);
    bridgeMethods((route, handler) => rust.bridge(route, handler), 'fakes/memberships/rooms', rooms, ['createRoom', 'token', 'recording', 'close', 'recordingFile']);
    return {
      tools: moduleTools('memberships'),
      makers: {
        offer: publishedOffer,
        plan,
        lesson: async (context) => (await publishedCourse(context)).lessonId,
        'memberships.courses.schedule:schedule': async (context) => (await publishedCourse(context)).lessonId,
        'memberships.members:contact': contact,
        'memberships.visits:booking': () => Promise.resolve(randomUUID()),
        'memberships.portal:contact': member,
        'memberships.lessons:contact': member,
        community: async (context) => (await community(context)).id,
        channel: async (context) => {
          const group = await community(context);
          const made = await context.call('memberships.channels.create', { communityId: group.id, name: 'Tips' });
          return String(made['id']);
        },
        'memberships.channels.access:channel': privateChannel,
        'memberships.channels.access:contact': channelGroupMember,
        live: async (context) => {
          const group = await community(context);
          const made = await context.call('memberships.live.start', { title: 'Studio live', communityId: group.id });
          return String(made['id']);
        },
        'memberships.points:contact': member,
        'memberships.join-requests:contact': member,
        report,
        certificate,
        'memberships.assignments:assignment': (context) => handedIn(context, { name: 'Your essay', kind: 'assignment', assignment: { instructions: 'Write a page.' } }, { text: 'My essay' }),
        'memberships.attempts:attempt': (context) =>
          handedIn(context, { name: 'Your quiz', kind: 'quiz', quiz: { questions: [{ key: 'q1', label: 'How many breaths?', type: 'choice', options: ['One', 'Two'], correct: [1] }], passPercent: 80, retakes: 0 } }, { answers: { q1: 0 } }),
        'memberships.erasure-requests:request': async (context) => {
          const contactId = await contact(context);
          const made = await context.call('erasure-requests.create', { contactId, source: 'portal' });
          return String(made['id']);
        },
        'memberships.checkout:offer': (context) => paidOffer(context, (made) => readyPaymentAccount(pools.migrator, fakes, made)),
        'memberships.badges:contact': member,
        'memberships.certificates:contact': member,
        'memberships.links:contact': member,
        'memberships.portal.files:contact': member,
        'memberships.portal.files:file': async (context) => {
          const recordId = typeof context.made['contactId'] === 'string' ? context.made['contactId'] : await member(context);
          const made = await context.call('records.files.upload', { recordId, name: 'Lease.pdf', contentType: 'application/pdf', contentBase64: 'JVBERi0xLjQK' });
          return String(made['id']);
        },
        'memberships.portal.files:folder': async (context) => {
          const recordId = typeof context.made['contactId'] === 'string' ? context.made['contactId'] : await member(context);
          const folder = await context.call('records.files.folders.create', { recordId, name: 'Contracts' });
          await context.call('records.files.upload', { recordId, name: 'Terms.pdf', contentType: 'application/pdf', contentBase64: 'JVBERi0xLjQK', folderId: folder['id'] });
          return String(folder['id']);
        },
      },
    };
  },
});
