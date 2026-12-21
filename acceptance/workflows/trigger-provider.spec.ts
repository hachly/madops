// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import type { BindingFile, Bindings } from '../../tests/src/acceptance/types.ts';
import { castAccount, handle, writeIn, CHANNEL_TOOLS } from '../_support/channels.ts';
import { W, chain, enrolled, key, live, poll, settle, stepLog, trigger } from '../_support/workflows.ts';
import { allEnrollments, handed, listening, publishRefusedAfter, viewOnlyAddsTrigger } from './helpers-triggers.ts';
import { ADMIN, USER, as, platformFake } from '../_support/platform.ts';
import { R, done, ident, rest, userId } from '../_support/steps.ts';
import { AD_TOOLS, META_LEAD_TOOLS, fakeAds, leadAd, metaLeadAd } from '../marketing/ads-support.ts';
import * as A from '../contracts/ads.ts';
import * as C from '../contracts/contacts.ts';
import type { Harness } from '../../tests/src/boot.ts';
import type { Expect } from '../../tests/src/acceptance/types.ts';
import { KIM } from '../_support/messaging.ts';
import * as I from '../contracts/integrations.ts';

const T = W.TRIGGERS;
const LISTEN = ['workflows.create', 'workflows.get', 'workflows.publish', 'workflows.enrollments.list', 'workflows.enrollments.get'];

const META_LEADS = [...LISTEN, ...META_LEAD_TOOLS, 'contacts.list'];
const LEADS = [...LISTEN, ...AD_TOOLS, 'ads.publish', 'ads.sync', 'ad-leads.mapping.update', 'contacts.list'];

export const uses: BindingFile['uses'] = {
  'workflows.trigger.provider.ac1': META_LEADS,
  'workflows.trigger.provider.ac2': ['workflows.create', 'workflows.get'],
  'workflows.trigger.provider.ac3': [...LEADS, 'ad-accounts.disconnect'],
  'workflows.trigger.provider.ac4': META_LEADS,
  'workflows.trigger.provider.ac6': [...LEADS, 'contacts.create', 'ad-leads.sync'],
  'workflows.trigger.provider.ac5': [...LISTEN, ...CHANNEL_TOOLS],
  'workflows.trigger.provider.ac7': [...LISTEN, 'slack.connections.create', 'slack.connections.delete', 'notifications.list'],
};

export const pending: BindingFile['pending'] = {
  'workflows.trigger.provider.ac8':
    'needs a connected Shopify store, and no Shopify connection is offered',
};

const withEmail = async (h: Harness, expect: Expect, email: string) =>
  (await done(expect, rest(h, USER), C.ContactList, { filter: { field: 'email', op: 'is', value: email }, limit: 10 }, `finding Contacts with ${email}`)).contacts;

async function leadArrives(find: () => Promise<{ id: string }[]>, what: string): Promise<string> {
  return (await poll(async () => (await find())[0] ?? null, what, 30_000)).id;
}

export default {
  'workflows.trigger.provider.ac1': async ({ h, expect }) => {
    const lead = await metaLeadAd(h, expect);
    const wf = await listening(h, expect, 'Spring sign-ups', trigger(T.leadForm, { channelAccountId: lead.accountId }));
    const email = ident(h, 'ada@example.com');
    await lead.answer({ full_name: 'Ada Lovelace', email });
    const ada = await leadArrives(() => withEmail(h, expect, email), "Ada's Contact from the lead");
    const e = await enrolled(h, expect, wf.id, ada, "Ada enrolled in 'Spring sign-ups'");
    await handed(h, expect, e.id, ['Ada Lovelace', email], "the lead form's answers");
  },

  'workflows.trigger.provider.ac3': async ({ h, expect }) => {
    const lead = await leadAd(h, expect);
    const text = await publishRefusedAfter(h, expect, `Spring sign-ups ${key('p')}`, trigger(T.leadForm, { channelAccountId: lead.accountId }), async () => {
      await done(expect, rest(h, ADMIN), A.AdAccountDisconnect, { id: lead.accountId }, `disconnecting '${lead.accountName}'`);
    });
    expect.ok(text.includes(lead.accountName), `the refusal names '${lead.accountName}' to reconnect: ${text}`);
  },

  'workflows.trigger.provider.ac4': async ({ h, expect }) => {
    const lead = await metaLeadAd(h, expect);
    const wf = await listening(h, expect, `Spring sign-ups ${key('t')}`, trigger(T.leadForm, { channelAccountId: lead.accountId }));
    const email = ident(h, 'omar@example.com');
    const first = await lead.answer({ full_name: 'Omar Twice', email });
    const omar = await leadArrives(() => withEmail(h, expect, email), 'the Contact from the first lead');
    await first.redeliver();
    await h.engine?.settle();
    expect.equal((await withEmail(h, expect, email)).length, 1, 'one Contact is found or added');
    await enrolled(h, expect, wf.id, omar, 'Omar enrolled');
    await h.clock.advance(65_000);
    expect.equal((await allEnrollments(h, expect, wf.id)).length, 1, 'and enrolled once');
  },

  'workflows.trigger.provider.ac6': async ({ h, expect }) => {
    const lead = await leadAd(h, expect);
    const wf = await listening(h, expect, 'TikTok sign-ups', trigger(T.leadForm, { channelAccountId: lead.accountId }));
    const phone = `+1202555${String(Date.now()).slice(-4)}`;
    const bob = await done(expect, rest(h, USER), C.ContactCreate, { firstName: 'Bob', lastName: 'Lead', phone }, 'Bob, with his phone');
    fakeAds(h).answer(lead.ref, lead.adRef, { full_name: 'Bob Lead', phone_number: phone });
    await done(expect, rest(h, ADMIN), A.LeadSync, { adAccountId: lead.accountId }, 'reading the TikTok lead form');
    await enrolled(h, expect, wf.id, bob.id, "Bob enrolled in 'TikTok sign-ups' by a lead with his phone");
  },

  'workflows.trigger.provider.ac2': async ({ h, expect }) => {
    await viewOnlyAddsTrigger(h, expect, 'Spring sign-ups', trigger(T.leadForm, {}));
  },

  'workflows.trigger.provider.ac7': async ({ h, expect }) => {
    const { code } = platformFake(h, 'slack').approve('acme-team');
    const connection = await done(expect, as(h, ADMIN), I.SlackConnect, { code, channels: ['#sales'] }, "connecting 'acme-team'");
    try {
      const kims = async () => (await done(expect, as(h, KIM), R.NotificationList, {}, "reading Kim's Notifications")).notifications.reduce((sum, n) => sum + n.count, 0);
      const before = await kims();
      const notifyId = key('notify');
      const wf = await live(h, expect, 'Team ping', chain([trigger(T.slackMessage, { channel: '#sales' })], [{ id: notifyId, kind: 'notify', to: [{ userId: userId(h, KIM) }], title: 'Heard in #sales' }]), { who: USER });
      const sent = await platformFake(h, 'slack').post('acme-team', '#sales', 'can someone call the Lees back?', 'Pat');
      expect.ok(sent.status < 300, 'the message arrives');
      const runs = await poll(async () => {
        const all = await allEnrollments(h, expect, wf.id);
        return all.length ? all : null;
      }, "'Team ping' to start", 20_000);
      expect.equal(runs[0]?.record ?? null, null, 'the workflow starts without a Record');
      const e = await settle(h, expect, runs[0]?.id ?? '', (x) => x.status !== 'active', 'the run');
      const logged = stepLog(expect, e, notifyId, 'the notify step');
      expect.equal(logged.outcome, 'done', `the step notifying Kim runs (${JSON.stringify(logged)})`);
      const after = await poll(async () => ((await kims()) > before ? true : null), 'a Notification for Kim', 10_000).catch(() => false);
      expect.ok(after, 'Kim gets a Notification');
    } finally {
      await done(expect, as(h, ADMIN), I.SlackDisconnect, { id: connection.id }, 'disconnecting Slack');
    }
  },

  'workflows.trigger.provider.ac5': async ({ h, expect }) => {
    const account = await castAccount(h, expect, 'Acme Instagram');
    const wf = await listening(h, expect, 'Comment price', trigger(T.socialComment, { channelAccountId: account.id, match: { type: 'contains', phrase: 'price' } }));
    const body = 'price please';
    const { message } = await writeIn(h, expect, 'instagram', { account: 'Acme Instagram', from: handle('ada'), name: 'Ada Lovelace', body, kind: 'comment', postId: `post-${handle('p')}` });
    const e = await enrolled(h, expect, wf.id, message.contactId, "Ada's Contact enrolled by her comment");
    await handed(h, expect, e.id, [body], 'the comment');
  },
} satisfies Bindings;
