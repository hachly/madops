// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import type { BindingFile, Bindings } from '../../tests/src/acceptance/types.ts';
import type { Harness } from '../../tests/src/boot.ts';
import type { Expect } from '../../tests/src/acceptance/types.ts';
import { ACCOUNT_TOOLS, channelAccount } from '../_support/messaging.ts';
import { HOUR, KIM, M, SAM, after, connectPages, draft as postDraft, fakeNetwork, page, pass } from '../_support/marketing.ts';
import { tokenOf, visitor } from '../marketing/helpers.ts';
import { R, done, userId } from '../_support/steps.ts';
import { USER, W, call, chain, draft, get, key, live, poll, refused, rest, sms, trigger } from '../_support/workflows.ts';
import { allEnrollments, handed, viewOnlyAddsTrigger } from './helpers-triggers.ts';

const T = W.TRIGGERS;

const POSTS = ['workflows.create', 'workflows.get', 'workflows.publish', 'workflows.enrollments.list', 'workflows.enrollments.get', 'social-accounts.connect', 'social.posts.create', 'social.posts.schedule', 'notifications.list'];

export const uses: BindingFile['uses'] = {
  'workflows.trigger.social-post.ac1': POSTS,
  'workflows.trigger.social-post.ac2': ['workflows.create', 'workflows.get'],
  'workflows.trigger.social-post.ac5': POSTS,
  'workflows.trigger.social-post.ac3': ['workflows.create', 'workflows.get', 'workflows.publish', ...ACCOUNT_TOOLS],
  'workflows.trigger.social-post.ac4': [...POSTS, 'campaigns.review-links.create', 'campaigns.review-links.open', 'campaigns.approval.decide'],
};

export const pending: BindingFile['pending'] = {};

const kims = async (h: Harness, expect: Expect) => (await done(expect, rest(h, KIM), R.NotificationList, {}, "reading Kim's Notifications")).notifications.reduce((sum, n) => sum + n.count, 0);

async function postFailed(h: Harness, expect: Expect, options: { channelAccountId?: string } = {}) {
  const notifyId = key('notify');
  const wf = await live(
    h,
    expect,
    `Post failed ${key('w')}`,
    chain([trigger(W.TRIGGERS.postFailed, options)], [{ id: notifyId, kind: 'notify', to: [{ userId: userId(h, KIM) }], title: 'Post {{trigger.postId}} failed: {{trigger.reason}}' }]),
    { who: USER },
  );
  return { wf, notifyId };
}

async function scheduled(h: Harness, expect: Expect, accountIds: string[], text: string) {
  const p = await postDraft(h, expect, { accountIds, text });
  await done(expect, rest(h, SAM), M.PostSchedule, { id: p.id, at: after(h, HOUR) }, 'scheduling it an hour ahead');
  return p;
}

const startedRuns = (h: Harness, expect: Expect, workflowId: string) =>
  poll(async () => {
    const all = await allEnrollments(h, expect, workflowId);
    return all.length > 0 ? all : null;
  }, 'the workflow to start', 30_000);

export default {
  'workflows.trigger.social-post.ac1': async ({ h, expect }) => {
    const { accounts, refs } = await connectPages(h, expect, 1);
    const [account] = accounts;
    const [ref] = refs;
    if (!account || !ref) throw new Error('no account connected');
    const before = await kims(h, expect);
    const { wf } = await postFailed(h, expect);
    const p = await scheduled(h, expect, [account.id], 'Spring sale this weekend.');
    fakeNetwork(h).rejectNext(ref, 'The image is too small.');
    await pass(h, HOUR + 60_000);
    const [run] = await startedRuns(h, expect, wf.id);
    expect.equal(run?.record ?? null, null, 'the workflow starts without a Record');
    await handed(h, expect, run?.id ?? '', [p.id, 'too small'], 'the post and the reason');
    const notified = await poll(async () => ((await kims(h, expect)) > before ? true : null), 'a Notification for Kim', 20_000).catch(() => false);
    expect.ok(notified, 'Kim gets a Notification');
  },

  'workflows.trigger.social-post.ac5': async ({ h, expect }) => {
    const { accounts, refs } = await connectPages(h, expect, 3);
    const tiktokRef = refs[2];
    if (accounts.length !== 3 || !tiktokRef) throw new Error('three accounts expected');
    const { wf } = await postFailed(h, expect);
    const p = await scheduled(h, expect, accounts.map((a) => a.id), 'One post for every account.');
    fakeNetwork(h).rejectNext(tiktokRef, 'The video is too long.');
    await pass(h, HOUR + 60_000);
    await startedRuns(h, expect, wf.id);
    await pass(h, 60_000);
    const runs = await allEnrollments(h, expect, wf.id);
    expect.equal(runs.length, 1, 'the workflow starts once');
    await handed(h, expect, runs[0]?.id ?? '', [p.id, 'too long'], 'for the post that failed on the third account');
  },

  'workflows.trigger.social-post.ac2': async ({ h, expect }) => {
    await viewOnlyAddsTrigger(h, expect, 'Post failed', trigger(T.postFailed));
  },

  'workflows.trigger.social-post.ac3': async ({ h, expect }) => {
    const main = await channelAccount(h, expect, 'Acme main number');
    const text = sms('Your post failed', main.id);
    const wf = await draft(h, expect, 'Post failed', chain([trigger(T.postFailed)], [text]));
    const message = refused(expect, await call(rest(h, USER), W.WorkflowPublish, { id: wf.id }), 'invalid_input', 'publishing an SMS step with no Record to send to', `steps.${text.id}`);
    expect.ok(/record/i.test(message), `the error says the SMS step needs a Record the trigger does not give, got ${message}`);
    expect.equal((await get(h, expect, wf.id)).liveVersion, null, 'no version is made');
  },
  'workflows.trigger.social-post.ac4': async ({ h, expect }) => {
    const sams = async () => (await done(expect, rest(h, SAM), R.NotificationList, {}, "reading Sam's Notifications")).notifications.reduce((sum, n) => sum + n.count, 0);
    await live(
      h,
      expect,
      `Post approved ${key('w')}`,
      chain([trigger(T.postApproved, {})], [{ id: key('notify'), kind: 'notify', to: [{ userId: userId(h, SAM) }], title: 'Post {{trigger.postId}} approved' }]),
      { who: USER },
    );
    const { account } = await page(h, expect);
    const p = await postDraft(h, expect, { accountIds: [account.id], text: `For the client ${key('p')}` });
    const before = await sams();
    const link = await done(expect, rest(h, SAM), M.LinkCreate, { id: p.id, email: `client.${key('c')}@example.com` }, 'Sam sending the post to the client for approval');
    const token = tokenOf(link.url);
    const opened = await done(expect, visitor(h), M.LinkOpen, { link: token }, 'the client opening it');
    await done(expect, visitor(h), M.ApprovalDecide, { id: p.id, decision: 'approve', link: token, contentVersion: opened.campaign.contentVersion }, 'the client approving it');
    const notified = await poll(async () => {
      await h.engine?.settle();
      return (await sams()) > before ? true : null;
    }, 'a Notification for Sam', 30_000).catch(() => false);
    expect.ok(notified, 'Sam gets a Notification');
  },
} satisfies Bindings;
