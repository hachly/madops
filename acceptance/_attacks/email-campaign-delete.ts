// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { mkdirSync, readdirSync, statSync } from 'node:fs';
import { join } from 'node:path';
import { fileURLToPath } from 'node:url';
import type { Harness } from '../../tests/src/boot.ts';
import { holdWrite } from '../../tests/src/hold.ts';
import type { BrowserPage } from '../../tests/src/browser.ts';
import type { Driver, Outcome } from '../../tests/src/drivers.ts';
import type { AttackChecks } from '../../tests/src/acceptance/attacks.ts';
import type { Expect } from '../../tests/src/acceptance/types.ts';
import { E, sender } from '../_support/email.ts';
import { fake } from '../_support/fakes.ts';
import { lacking } from '../_support/platform.ts';
import { ADMIN, OWNER, done, entries, rest, userId, withRole } from '../_support/steps.ts';
import { audience, campaign, campaignSender, jobIdOf, mailsTo, resultsWhen, sentNow, settled, untilJob, untilMails, type Audience } from '../marketing/email-sends.ts';
import { DAY, M, MINUTE, SAM } from '../marketing/helpers.ts';

const DELETE = 'email-campaigns.delete';
const KIM = 'Kim';
const SPRING = 'Spring check-up reminder';

const HOUR_MS = 3_600_000;
const pause = (ms: number) => new Promise<void>((resolve) => setTimeout(resolve, ms));
const said = (o: Outcome) => (o.ok ? 'ok' : `${o.error.code}: ${o.error.message}`);
const codeOf = (o: Outcome) => (o.ok ? 'ok' : o.error.code);

async function stored(h: Harness, id: string): Promise<Record<string, unknown> | null> {
  const { rows } = await h.pools.admin.query<{ r: Record<string, unknown> }>('SELECT to_jsonb(c) AS r FROM campaigns c WHERE id = $1', [id]);
  return rows[0]?.r ?? null;
}

async function placesOf(h: Harness, id: string, name: string, folderId: string | null, d: Driver = rest(h, ADMIN)) {
  const listed = d.call('email-campaigns.list', { q: name, limit: 100 });
  const inFolder = folderId === null ? null : d.call('email-campaigns.list', { folderId, limit: 100 });
  const folders = d.call('email-campaigns.folders.list', {});
  const calendar = d.call('campaigns.list', { from: new Date(h.clock.now() - 30 * DAY).toISOString(), to: new Date(h.clock.now() + 30 * DAY).toISOString(), types: ['email'], limit: 1000 });
  const ids = async (o: Promise<Outcome> | null, key: string) => {
    if (o === null) return null;
    const out = await o;
    return out.ok ? ((out.data as Record<string, { id: string }[]>)[key] ?? []).some((c) => c.id === id) : `refused ${said(out)}`;
  };
  const folderCount = await folders.then((o) => (o.ok ? ((o.data as { folders: { id: string; campaigns: number }[] }).folders.find((f) => f.id === folderId)?.campaigns ?? null) : `refused ${said(o)}`));
  return { list: await ids(listed, 'campaigns'), folder: await ids(inFolder, 'campaigns'), folderCount, calendar: await ids(calendar, 'campaigns') };
}

async function filedDraft(h: Harness, expect: Expect, name: string, to?: Audience) {
  const readers = to ?? (await audience(h, expect, 1));
  const c = await campaign(h, expect, readers, { name });
  const folder = expect.done<{ id: string }>(await rest(h, ADMIN).call('email-campaigns.folders.create', { name: `Reminders ${Math.random().toString(36).slice(2, 7)}` }), 'a folder for it');
  expect.done(await rest(h, ADMIN).call('email-campaigns.move', { ids: [c.id], folderId: folder.id }), 'filing it');
  await done(expect, rest(h, ADMIN), M.CampaignReschedule, { id: c.id, scheduledAt: new Date(h.clock.now() + 5 * DAY).toISOString() }, 'giving it a day on the calendar');
  return { id: c.id, name, folderId: folder.id, to: readers };
}

async function cancelledBeforeAny(h: Harness, expect: Expect, name: string) {
  const to = await audience(h, expect, 2);
  const c = await campaign(h, expect, to, { name });
  await done(expect, rest(h, SAM), M.EmailCampaignSchedule, { id: c.id, at: new Date(h.clock.now() + 3 * DAY).toISOString() }, 'scheduling it three days ahead');
  const cancelled = await done(expect, rest(h, SAM), M.EmailCampaignCancel, { id: c.id }, 'cancelling it');
  return { id: c.id, name, status: cancelled.status, to };
}

async function sendingInBatches(h: Harness, expect: Expect, name: string) {
  const to = await audience(h, expect, 3);
  const c = await campaign(h, expect, to, { name });
  const mark = fake(h, 'email').sent.length;
  const sent = await done(expect, rest(h, SAM), M.EmailCampaignSchedule, { id: c.id, batch: { size: 1, everyMinutes: 60 } }, 'sending it one an hour');
  await untilMails(h, mark, to, 1, 'the first batch going');
  return { id: c.id, name, jobId: jobIdOf(expect, sent), to, mark };
}

async function heldEmails(h: Harness, jobId: string): Promise<string[]> {
  return (await h.pools.admin.query<{ status: string }>('SELECT status FROM email_messages WHERE bulk_job_id = $1 ORDER BY status', [jobId])).rows.map((r) => r.status);
}

async function heldScene(h: Harness, expect: Expect, name: string) {
  const own = await sender(h, expect, `hello@w${Math.random().toString(36).slice(2, 8)}.acme.example`);
  const domain = await done(expect, rest(h, ADMIN), E.DomainGet, { id: own.domainId }, 'reading its domain');
  await done(expect, rest(h, ADMIN), E.DomainWarmUpSet, { id: own.domainId, dailyLimit: 0 }, 'setting its daily limit to 0');
  const to = await audience(h, expect, 2);
  const c = await campaign(h, expect, to, { name, from: own.address });
  const mark = fake(h, 'email').sent.length;
  const sent = await done(expect, rest(h, SAM), M.EmailCampaignSchedule, { id: c.id }, `sending ${name} now`);
  const jobId = jobIdOf(expect, sent);
  await untilJob(h, expect, jobId, settled, `${name}'s send finishing`);
  return { id: c.id, to, jobId, mark, domainId: own.domainId, warming: domain.warmUp !== null, emails: await heldEmails(h, jobId) };
}

async function undone(d: Driver, entryId: string): Promise<unknown> {
  const out = await d.call('activity-log.undo', { entryId });
  return out.ok ? { conflicts: (out.data as { conflicts?: unknown[] }).conflicts ?? [] } : `refused ${said(out)}`;
}

function shotDir(): string {
  const logs = fileURLToPath(new URL('../../.check/logs/', import.meta.url));
  let newest = '';
  let at = 0;
  try {
    for (const name of readdirSync(logs)) {
      const s = statSync(join(logs, name));
      if (s.isDirectory() && s.mtimeMs > at) {
        at = s.mtimeMs;
        newest = name;
      }
    }
  } catch {
  }
  const dir = join(logs, newest, 'email-campaign-delete');
  mkdirSync(dir, { recursive: true });
  return dir;
}

async function shoot(page: BrowserPage, name: string): Promise<void> {
  await page.waitForTimeout(300);
  await page.screenshot({ path: join(shotDir(), `${name}.png`) }).catch(() => undefined);
}

async function dialogShown(page: BrowserPage) {
  const dialog = page.getByRole('dialog');
  const open = (await dialog.count()) > 0;
  const box = open ? await dialog.first().boundingBox() : null;
  const view = page.viewportSize();
  const inside = async (testId: string): Promise<boolean | null> => {
    const button = page.getByTestId(testId);
    if (box === null || (await button.count()) === 0) return null;
    const b = await button.first().boundingBox();
    return b === null ? null : b.x >= box.x - 1 && b.x + b.width <= box.x + box.width + 1 && b.y >= box.y - 1 && b.y + b.height <= box.y + box.height + 1;
  };
  const sideways = await page.evaluate(() => {
    const w = globalThis as unknown as { document: { documentElement: { scrollWidth: number } }; innerWidth: number };
    return w.document.documentElement.scrollWidth > w.innerWidth + 1;
  });
  return {
    open,
    text: open ? ((await dialog.first().textContent()) ?? '').replace(/\s+/g, ' ').trim() : '',
    onScreen: box === null || view === null ? null : box.x >= 0 && box.x + box.width <= view.width && box.y >= 0 && box.y + box.height <= view.height,
    confirmInside: await inside('email-delete-confirm'),
    closeInside: await inside('email-delete-close'),
    sideways,
  };
}

const checks: AttackChecks = {
  async 'the sender is ready'({ h, expect }) {
    await campaignSender(h, expect);
  },

  async 'a draft deletes over REST, the CLI and MCP, leaving the list, its folder and the calendar, and Undo or the Activity log brings it back'({ h, expect }) {
    const surfaces: [string, Driver][] = [
      ['rest', rest(h, ADMIN)],
      ['cli', h.as(ADMIN, { subAccount: 'Acme' }).driver('cli')],
      ['mcp', h.assistant(ADMIN, { subAccount: 'Acme' }).driver('mcp')],
    ];
    const seen: Record<string, unknown> = {};
    for (const [surface, d] of surfaces) {
      const c = await filedDraft(h, expect, `${SPRING} ${surface}`);
      const before = { places: await placesOf(h, c.id, c.name, c.folderId), row: await stored(h, c.id) };
      const entriesBefore = (await entries(h, c.id)).length;
      const deleted = await d.call(DELETE, { id: c.id });
      const gone = { places: await placesOf(h, c.id, c.name, c.folderId), get: codeOf(await rest(h, ADMIN).call('email-campaigns.get', { id: c.id })), again: said(await d.call(DELETE, { id: c.id })) };
      const all = await entries(h, c.id);
      const entry = all.at(-1);
      let back: unknown = null;
      if (surface === 'cli') {
        const log = await d.call('activity-log.list', { recordId: c.id, limit: 10 });
        const found = log.ok ? ((log.data as { entries: { id: string }[] }).entries[0]?.id ?? null) : null;
        back = { foundInLog: found === entry?.id, undo: found === null ? 'no entry found' : await undone(d, found) };
      } else {
        back = { undo: entry ? await undone(d, entry.id) : 'no entry' };
      }
      const after = await stored(h, c.id);
      seen[surface] = {
        deleted: deleted.ok ? (deleted.data as { status: string }).status : said(deleted),
        before: before.places,
        gone,
        newEntries: all.length - entriesBefore,
        back,
        restored: await placesOf(h, c.id, c.name, c.folderId),
        get: codeOf(await rest(h, ADMIN).call('email-campaigns.get', { id: c.id })),
        sameRow: JSON.stringify({ ...after, version: null, updated_at: null }) === JSON.stringify({ ...before.row, version: null, updated_at: null }),
      };
    }
    const expected = {
      deleted: 'draft',
      before: { list: true, folder: true, folderCount: 1, calendar: true },
      gone: { places: { list: false, folder: false, folderCount: 0, calendar: false }, get: 'not_found', again: 'not_found: Not found.' },
      newEntries: 1,
      restored: { list: true, folder: true, folderCount: 1, calendar: true },
      get: 'ok',
      sameRow: true,
    };
    expect.equal(
      seen,
      {
        rest: { ...expected, back: { undo: { conflicts: [] } } },
        cli: { ...expected, back: { foundInLog: true, undo: { conflicts: [] } } },
        mcp: { ...expected, back: { undo: { conflicts: [] } } },
      },
      `"${SPRING}" deletes over every surface, leaves the list, folder and calendar, and comes back`,
    );
  },

  async 'a Campaign scheduled, sending or paused is refused saying to cancel it, one any email of which went saying to file it, and nothing changes'({ h, expect }) {
    const scheduled = await campaign(h, expect, await audience(h, expect, 1), { name: 'Autumn flu clinic' });
    await done(expect, rest(h, SAM), M.EmailCampaignSchedule, { id: scheduled.id, at: new Date(h.clock.now() + 3 * DAY).toISOString() }, 'scheduling it');
    const sending = await sendingInBatches(h, expect, 'Hygiene week, in batches');
    const paused = await sendingInBatches(h, expect, 'Whitening offer, paused');
    expect.done(await rest(h, SAM).call('email-campaigns.pause', { id: paused.id }), 'pausing it');
    const sentTo = await audience(h, expect, 2);
    const sent = await campaign(h, expect, sentTo, { name: 'New patient welcome' });
    await sentNow(h, expect, sent.id, sentTo);
    const partway = await sendingInBatches(h, expect, 'Holiday hours, cancelled partway');
    await done(expect, rest(h, SAM), M.EmailCampaignCancel, { id: partway.id }, 'cancelling it after its first email went');

    const out: Record<string, unknown> = {};
    for (const [what, id] of [
      ['scheduled', scheduled.id],
      ['sending', sending.id],
      ['paused', paused.id],
      ['sent', sent.id],
      ['cancelled partway', partway.id],
    ] as const) {
      const status = (await done(expect, rest(h, ADMIN), M.EmailCampaignGet, { id }, `reading the ${what} one`)).status;
      const row = await stored(h, id);
      const count = (await entries(h, id)).length;
      const refused = await rest(h, ADMIN).call(DELETE, { id });
      const message = refused.ok ? 'deleted' : refused.error.message;
      out[what] = {
        status,
        code: codeOf(refused),
        field: refused.ok ? null : (refused.error.fields?.[0]?.path ?? null),
        says: message.includes('went out') && /file it in a folder/i.test(message) ? 'file it' : /cancel it/i.test(message) ? 'cancel it' : message,
        unchanged: JSON.stringify(await stored(h, id)) === JSON.stringify(row) && (await entries(h, id)).length === count,
      };
    }
    const going = (status: string) => ({ status, code: 'invalid_input', field: 'id', says: 'cancel it', unchanged: true });
    const went = (status: string) => ({ status, code: 'invalid_input', field: 'id', says: 'file it', unchanged: true });
    expect.equal(
      out,
      { scheduled: going('scheduled'), sending: going('sending'), paused: going('paused'), sent: went('sent'), 'cancelled partway': went('cancelled') },
      'each refused saying what to do, changing nothing',
    );
  },

  async 'a Campaign cancelled before any email went deletes, and Undo brings it back cancelled'({ h, expect }) {
    const c = await cancelledBeforeAny(h, expect, 'Saturday opening, cancelled');
    const deleted = await rest(h, ADMIN).call(DELETE, { id: c.id });
    const get = codeOf(await rest(h, ADMIN).call('email-campaigns.get', { id: c.id }));
    const entryId = deleted.ok ? deleted.operation?.entryId : undefined;
    const back = entryId === undefined ? 'no entry' : await undone(rest(h, ADMIN), entryId);
    const after = await rest(h, ADMIN).call('email-campaigns.get', { id: c.id });
    expect.equal(
      { cancelled: c.status, deleted: deleted.ok ? 'ok' : said(deleted), get, back, after: after.ok ? (after.data as { status: string }).status : said(after) },
      { cancelled: 'cancelled', deleted: 'ok', get: 'not_found', back: { conflicts: [] }, after: 'cancelled' },
      'a Campaign cancelled before any email went goes to the trash and comes back cancelled',
    );
  },

  async 'a draft with an approval asked deletes, its request no longer opens, and Undo brings both back'({ h, expect }) {
    const to = await audience(h, expect, 1);
    const c = await campaign(h, expect, to, { name: 'Implant consultation evening' });
    await done(expect, rest(h, SAM), M.EmailCampaignSchedule, { id: c.id, at: new Date(h.clock.now() + 4 * DAY).toISOString() }, 'scheduling it');
    await done(expect, rest(h, SAM), M.ApprovalRequest, { id: c.id, approverIds: [userId(h, OWNER)] }, 'asking the Owner to approve it');
    const asked = await done(expect, rest(h, ADMIN), M.EmailCampaignGet, { id: c.id }, 'reading it');
    const deleted = await rest(h, ADMIN).call(DELETE, { id: c.id });
    const decideGone = codeOf(await rest(h, OWNER).call('campaigns.approval.decide', { id: c.id, decision: 'approve' }));
    const entryId = deleted.ok ? deleted.operation?.entryId : undefined;
    const back = entryId === undefined ? 'no entry' : await undone(rest(h, ADMIN), entryId);
    const after = await done(expect, rest(h, ADMIN), M.EmailCampaignGet, { id: c.id }, 'reading it back');
    const decided = codeOf(await rest(h, OWNER).call('campaigns.approval.decide', { id: c.id, decision: 'approve' }));
    expect.equal(
      { asked: [asked.status, asked.approval], deleted: deleted.ok ? 'ok' : said(deleted), decideGone, back, after: [after.status, after.approval], decided },
      { asked: ['draft', 'requested'], deleted: 'ok', decideGone: 'not_found', back: { conflicts: [] }, after: ['draft', 'requested'], decided: 'ok' },
      'its approval request closes with it and opens again on undo',
    );
  },

  async 'the delete right is required, Email view is not, and a Role that sees few Contacts never reads "none went"'({ h, expect }) {
    const draft = await campaign(h, expect, await audience(h, expect, 1), { name: 'Braces open day' });
    const row = await stored(h, draft.id);
    const noDelete = await withRole(h, KIM, lacking('marketing', ['delete']), async () => rest(h, KIM).call(DELETE, { id: draft.id }));
    const cancelled = await cancelledBeforeAny(h, expect, 'Late opening, cancelled');
    const withoutEmailView = { rights: { ...lacking('marketing', []).rights, email: lacking('email', ['view']).rights['email'] ?? [] } };
    const noEmailView = await withRole(h, KIM, withoutEmailView, async () => rest(h, KIM).call(DELETE, { id: cancelled.id }));
    const partway = await sendingInBatches(h, expect, 'Recall reminders, cancelled partway');
    await done(expect, rest(h, SAM), M.EmailCampaignCancel, { id: partway.id }, 'cancelling it after its first email went');
    const assigned = await withRole(h, KIM, lacking('marketing', [], { onlyAssigned: true }), async () => rest(h, KIM).call(DELETE, { id: partway.id }));
    expect.equal(
      {
        noDelete: codeOf(noDelete),
        unchanged: JSON.stringify(await stored(h, draft.id)) === JSON.stringify(row),
        noEmailView: said(noEmailView),
        assigned: assigned.ok ? 'deleted' : [assigned.error.code, assigned.error.message.includes('went out')],
      },
      { noDelete: 'forbidden', unchanged: true, noEmailView: 'ok', assigned: ['invalid_input', true] },
      'the right asked is Marketing delete alone, and the went-out read sees every email',
    );
  },

  async 'a Campaign whose emails Email holds for a later day is set to go: refused saying to cancel it'({ h, expect }) {
    const held = await heldScene(h, expect, 'Spring check-up reminder, held');
    const row = await stored(h, held.id);
    const out = await rest(h, ADMIN).call(DELETE, { id: held.id });
    expect.equal(
      { warming: held.warming, emails: held.emails, code: codeOf(out), saysCancel: out.ok ? false : /cancel it/i.test(out.error.message), unchanged: JSON.stringify(await stored(h, held.id)) === JSON.stringify(row) },
      { warming: true, emails: ['held', 'held'], code: 'invalid_input', saysCancel: true, unchanged: true },
      `a Campaign whose emails are all held for a later day is refused saying to cancel it (${said(out)})`,
    );
  },

  async 'cancelling a Campaign whose emails Email holds for a later day stops them, and it can then be deleted'({ h, expect }) {
    const cancelling = await heldScene(h, expect, 'Autumn check-up reminder, held');
    const left = await heldScene(h, expect, 'Winter check-up reminder, held');
    const refusedBefore = await rest(h, ADMIN).call(DELETE, { id: cancelling.id });
    const figures = async () => {
      const results = await done(expect, rest(h, SAM), M.EmailCampaignResults, { id: cancelling.id }, 'reading its results');
      const health = await done(expect, rest(h, ADMIN), E.HealthGet, {}, 'reading sending health');
      const domain = await done(expect, rest(h, ADMIN), E.DomainGet, { id: cancelling.domainId }, 'reading its domain');
      const mine = health.domains.find((d) => d.domainId === cancelling.domainId) ?? null;
      return {
        results: { emails: results.emails, delivered: results.delivered, bounced: results.bounced, complained: results.complained, failed: results.sends.map((x) => x.failed) },
        health: mine === null ? null : { sent: mine.sent, deliveryRate: mine.deliveryRate, bounceRate: mine.bounceRate, complaintRate: mine.complaintRate, marketing: mine.marketing },
        usedToday: domain.warmUp?.usedToday ?? null,
      };
    };
    const before = await figures();
    const cancelled = await rest(h, SAM).call('email-campaigns.cancel', { id: cancelling.id });
    const afterCancel = await figures();
    const stopped = (await h.pools.admin.query<{ status: string; status_detail: string | null }>('SELECT status, status_detail FROM email_messages WHERE bulk_job_id = $1 ORDER BY id', [cancelling.jobId])).rows;
    await done(expect, rest(h, ADMIN), E.DomainWarmUpSet, { id: cancelling.domainId, dailyLimit: null }, 'lifting its daily limit');
    for (let day = 0; day < 17; day++) {
      await h.clock.advance(DAY);
      await h.engine?.settle();
    }
    const deletedAfter = said(await rest(h, ADMIN).call(DELETE, { id: cancelling.id }));
    const seen = {
      refusedBefore: refusedBefore.ok ? 'deleted' : [refusedBefore.error.code, /cancel it/i.test(refusedBefore.error.message)],
      cancelled: said(cancelled),
      stopped,
      countsUnchanged: JSON.stringify(afterCancel) === JSON.stringify(before),
      before,
      afterCancel,
      cancelledLeft: mailsTo(h, cancelling.mark, cancelling.to).length,
      cancelledEmails: await heldEmails(h, cancelling.jobId),
      leftLeft: mailsTo(h, left.mark, left.to).length,
      deletedAfter,
    };
    console.log(`EMAIL-CAMPAIGN-DELETE held cancel ${JSON.stringify(seen)}`);
    expect.equal(
      {
        refusedBefore: seen.refusedBefore,
        cancelled: seen.cancelled.startsWith('ok'),
        stopped: seen.stopped.map((e) => [e.status, e.status_detail]),
        countsUnchanged: seen.countsUnchanged,
        cancelledLeft: seen.cancelledLeft,
        leftLeft: seen.leftLeft,
        deletedAfter: seen.deletedAfter.startsWith('ok'),
      },
      {
        refusedBefore: ['invalid_input', true],
        cancelled: true,
        stopped: [
          ['failed', 'Not sent: its send was cancelled before it went.'],
          ['failed', 'Not sent: its send was cancelled before it went.'],
        ],
        countsUnchanged: true,
        cancelledLeft: 0,
        leftLeft: 2,
        deletedAfter: true,
      },
      `a cancel stops held emails, counted against nothing, and the cancelled Campaign then deletes (${JSON.stringify(seen)})`,
    );
  },

  async 'cancelling a Campaign held for a later day on a domain with history leaves its statistics, results and health as they were'({ h, expect }) {
    const withHistory = async (name: string) => {
      const own = await sender(h, expect, `hello@h${Math.random().toString(36).slice(2, 8)}.acme.example`);
      const to = await audience(h, expect, 4);
      const c = await campaign(h, expect, to, { name, from: own.address });
      const { mails } = await sentNow(h, expect, c.id, to);
      expect.equal(mails.length, 4, `${name} reached its four readers`);
      for (const m of mails.slice(0, 3)) await fake(h, 'email').report(m.id, 'delivered');
      const last = mails[3];
      if (last) await fake(h, 'email').report(last.id, 'bounced', { bounce: 'temporary' });
      await resultsWhen(h, expect, c.id, (r) => r.delivered.count === 3 && r.bounced.count === 1, `${name}: three delivered and one bounced`);
      return { id: c.id, domainId: own.domainId, address: own.address };
    };
    const sent = await withHistory('Spring newsletter, with history');
    const control = await withHistory('Spring newsletter, the control');

    await done(expect, rest(h, ADMIN), E.DomainWarmUpSet, { id: sent.domainId, dailyLimit: 0 }, 'setting its daily limit to 0');
    const to = await audience(h, expect, 2);
    const held = await campaign(h, expect, to, { name: 'Summer check-up reminder, held', from: sent.address });
    const mark = fake(h, 'email').sent.length;
    const scheduled = await done(expect, rest(h, SAM), M.EmailCampaignSchedule, { id: held.id }, 'sending it now');
    const jobId = jobIdOf(expect, scheduled);
    await untilJob(h, expect, jobId, settled, 'its send finishing');
    const heldBefore = await heldEmails(h, jobId);

    const today = expect.done<{ period: { to: string } }>(await rest(h, SAM).call('email-campaigns.statistics.get', { preset: 'last-7-days' }), 'reading the statistics').period.to;
    const day = (n: number) => new Date(Date.parse(`${today}T00:00:00Z`) + n * DAY).toISOString().slice(0, 10);
    const window = { from: day(-2), to: day(20) };
    const resultsOf = async (id: string) => {
      const r = await done(expect, rest(h, SAM), M.EmailCampaignResults, { id }, 'reading its results');
      return { emails: r.emails, delivered: r.delivered, bounced: r.bounced, complained: r.complained, failed: r.sends.map((x) => x.failed) };
    };
    const figures = async () => {
      const stats = expect.done<{ totals: Record<string, { value: number | null }>; kinds: unknown[] }>(await rest(h, SAM).call('email-campaigns.statistics.get', window), 'reading the statistics');
      const health = await done(expect, rest(h, ADMIN), E.HealthGet, {}, 'reading sending health');
      const of = (domainId: string) => {
        const d = health.domains.find((x) => x.domainId === domainId);
        return d === undefined ? null : { sent: d.sent, deliveryRate: d.deliveryRate, bounceRate: d.bounceRate, complaintRate: d.complaintRate, marketing: d.marketing };
      };
      return {
        statistics: { totals: Object.fromEntries(Object.entries(stats.totals).map(([k, f]) => [k, f.value])), kinds: stats.kinds },
        results: { withHistory: await resultsOf(sent.id), held: await resultsOf(held.id) },
        health: { withHistory: of(sent.domainId), control: of(control.domainId) },
      };
    };
    const usedToday = async () => (await done(expect, rest(h, ADMIN), E.DomainGet, { id: sent.domainId }, 'reading its domain')).warmUp?.usedToday ?? null;

    const before = await figures();
    const usedBefore = await usedToday();
    const cancelled = await rest(h, SAM).call('email-campaigns.cancel', { id: held.id });
    const afterCancel = await figures();
    const usedAfter = await usedToday();
    await done(expect, rest(h, ADMIN), E.DomainWarmUpSet, { id: sent.domainId, dailyLimit: null }, 'lifting its daily limit');
    for (let d = 0; d < 17; d++) {
      await h.clock.advance(DAY);
      await h.engine?.settle();
    }
    const later17 = await figures();
    const seen = { heldBefore, cancelled: said(cancelled), stopped: await heldEmails(h, jobId), reached: mailsTo(h, mark, to).length, usedBefore, usedAfter, before, afterCancel, later17 };
    console.log(`EMAIL-CAMPAIGN-DELETE cancel against history ${JSON.stringify(seen)}`);
    expect.equal(
      {
        heldBefore,
        cancelled: seen.cancelled,
        stopped: seen.stopped,
        reached: seen.reached,
        historyCounted: before.results.withHistory.delivered.count === 3 && before.results.withHistory.bounced.count === 1 && (before.statistics.totals['sent'] ?? 0) > 0 && (before.health.withHistory?.sent ?? 0) > 0,
        usedAfter: seen.usedAfter,
        statistics: { afterCancel: afterCancel.statistics, later17: later17.statistics },
        results: { afterCancel: afterCancel.results, later17: later17.results },
        health: { afterCancel: afterCancel.health.withHistory, likeTheControl: [before.health.withHistory, afterCancel.health.withHistory, later17.health.withHistory] },
      },
      {
        heldBefore: ['held', 'held'],
        cancelled: 'ok',
        stopped: ['failed', 'failed'],
        reached: 0,
        historyCounted: true,
        usedAfter: usedBefore,
        statistics: { afterCancel: before.statistics, later17: before.statistics },
        results: { afterCancel: before.results, later17: before.results },
        health: { afterCancel: before.health.withHistory, likeTheControl: [before.health.control, afterCancel.health.control, later17.health.control] },
      },
      `a cancel counts against nothing on a domain with history (${JSON.stringify(seen)})`,
    );
  },

  async 'an email the dispatcher already took when its Campaign is cancelled goes once and stays sent'({ h, expect }) {
    const c = await heldScene(h, expect, 'Spring recall, taken as cancelled');
    await done(expect, rest(h, ADMIN), E.DomainWarmUpSet, { id: c.domainId, dailyLimit: null }, 'lifting its daily limit');
    const due = (await h.pools.admin.query<{ due: Date | null }>('SELECT min(due_at) AS due FROM email_messages WHERE bulk_job_id = $1', [c.jobId])).rows[0]?.due ?? null;
    if (due === null) throw new Error('its emails hold no due time');
    const hold = await holdWrite(h, 'email_messages', { bulk_job_id: c.jobId, status: 'sent' });
    let cancelled: Outcome | null = null;
    let reached = false;
    try {
      const moving = h.clock.advance(due.getTime() - h.clock.now() + HOUR_MS);
      try {
        await hold.reached('the dispatcher recording the first email sent', 120_000);
        reached = true;
      } catch {
      }
      const cancelling = rest(h, SAM).call('email-campaigns.cancel', { id: c.id });
      await pause(1500);
      await hold.release();
      cancelled = await cancelling;
      await moving;
    } finally {
      await hold.release();
    }
    await h.engine?.settle();
    const emails = (await h.pools.admin.query<{ to: string[]; status: string }>('SELECT to_addresses AS "to", status FROM email_messages WHERE bulk_job_id = $1 ORDER BY id', [c.jobId])).rows;
    const atProvider = (address: string) => fake(h, 'email').sent.slice(c.mark).filter((m) => m.to.includes(address)).length;
    const each = emails.map((e) => ({ status: e.status, atProvider: atProvider(e.to[0] ?? '') }));
    console.log(`EMAIL-CAMPAIGN-DELETE taken ${JSON.stringify({ reached, cancelled: cancelled === null ? null : said(cancelled), each })}`);
    expect.equal(
      {
        reached,
        cancelled: cancelled?.ok === true,
        sentOnce: each.filter((e) => e.status === 'sent').every((e) => e.atProvider === 1),
        someSent: each.some((e) => e.status === 'sent'),
        failedNeverSent: each.filter((e) => e.status === 'failed').every((e) => e.atProvider === 0),
        neverTwice: each.every((e) => e.atProvider <= 1),
        settled: each.every((e) => e.status === 'sent' || e.status === 'failed'),
      },
      { reached: true, cancelled: true, sentOnce: true, someSent: true, failedNeverSent: true, neverTwice: true, settled: true },
      `an email the dispatcher took goes once and stays sent (${JSON.stringify(each)})`,
    );
  },

  async 'a Campaign whose emails are held'({ h, expect }) {
    const held = await heldScene(h, expect, 'Dental hygiene week, held');
    return { id: held.id, jobId: held.jobId };
  },

  async 'a cancelled Campaign'({ h, expect }) {
    const c = await cancelledBeforeAny(h, expect, 'Weekend emergency line, cancelled');
    const { rows } = await h.pools.admin.query<{ jobs: unknown }>("SELECT bulk_job_ids AS jobs FROM campaigns WHERE id = $1", [c.id]);
    return { id: c.id, jobs: JSON.stringify(rows[0]?.jobs ?? null) };
  },

  async 'the Campaign screen deletes a draft with Undo, and says why for one going or sent'({ h, expect }) {
    const draft = await filedDraft(h, expect, `${SPRING} on screen`);
    const scheduled = await campaign(h, expect, await audience(h, expect, 1), { name: 'Autumn flu clinic on screen' });
    await done(expect, rest(h, SAM), M.EmailCampaignSchedule, { id: scheduled.id, at: new Date(h.clock.now() + 3 * DAY).toISOString() }, 'scheduling it');
    const sentTo = await audience(h, expect, 1);
    const sent = await campaign(h, expect, sentTo, { name: 'New patient welcome on screen' });
    await sentNow(h, expect, sent.id, sentTo);
    const partway = await sendingInBatches(h, expect, 'Holiday hours on screen');
    await done(expect, rest(h, SAM), M.EmailCampaignCancel, { id: partway.id }, 'cancelling it partway');
    const paused = await sendingInBatches(h, expect, 'Whitening offer on screen');
    expect.done(await rest(h, SAM).call('email-campaigns.pause', { id: paused.id }), 'pausing it');

    const browser = await h.browser();
    const page = await browser.page({ as: ADMIN, subAccount: 'Acme' });
    const seen: Record<string, unknown> = {};
    try {
      await page.setViewportSize({ width: 1440, height: 960 });
      const open = async (id: string) => {
        await page.goto(browser.path('Acme', `marketing/emails/${id}`));
        await page.getByTestId('email-delete').waitFor({ timeout: 20_000 });
      };

      await open(draft.id);
      await page.getByTestId('email-delete').click();
      await page.getByRole('dialog').waitFor();
      seen['draft dialog'] = await dialogShown(page);
      await shoot(page, 'draft-dialog-1440');
      await page.getByTestId('email-delete-confirm').click();
      await page.waitForURL(/\/marketing(\?|$)/, { timeout: 20_000 });
      const notice = page.getByRole('button', { name: 'Undo' });
      await notice.waitFor({ timeout: 10_000 });
      await shoot(page, 'draft-deleted-list-notice');
      seen['after confirm'] = {
        onList: await page.getByText(draft.name, { exact: true }).count(),
        get: codeOf(await rest(h, ADMIN).call('email-campaigns.get', { id: draft.id })),
        url: new URL(page.url()).search,
      };
      await notice.click();
      await page.getByText(draft.name, { exact: true }).first().waitFor({ timeout: 20_000 }).catch(() => undefined);
      await shoot(page, 'draft-undone-list');
      seen['after undo'] = { onList: await page.getByText(draft.name, { exact: true }).count(), get: codeOf(await rest(h, ADMIN).call('email-campaigns.get', { id: draft.id })) };

      for (const [what, id] of [
        ['scheduled', scheduled.id],
        ['sent', sent.id],
        ['paused', paused.id],
      ] as const) {
        const row = await stored(h, id);
        await open(id);
        await page.getByTestId('email-delete').click();
        await page.getByRole('dialog').waitFor();
        const shown = await dialogShown(page);
        await shoot(page, `${what}-dialog-1440`);
        await page.getByTestId('email-delete-close').click().catch(() => undefined);
        await page.getByRole('dialog').waitFor({ state: 'detached', timeout: 5_000 }).catch(() => undefined);
        seen[what] = { ...shown, closed: (await page.getByRole('dialog').count()) === 0, unchanged: JSON.stringify(await stored(h, id)) === JSON.stringify(row) };
      }
      await open(partway.id);
      await page.getByTestId('email-delete').click();
      await page.getByRole('dialog').waitFor();
      const partwayDialog = await dialogShown(page);
      await page.getByTestId('email-delete-confirm').click().catch(() => undefined);
      await page.waitForTimeout(1500);
      await shoot(page, 'partway-refused');
      const body = (await page.locator('body').textContent()) ?? '';
      seen['cancelled partway'] = {
        offered: partwayDialog.confirmInside === true,
        refusalShown: body.includes('went out') && /folder/i.test(body),
        noToolNames: !/email-campaigns\.[a-z]/.test(body),
        stays: page.url().includes(partway.id),
        get: codeOf(await rest(h, ADMIN).call('email-campaigns.get', { id: partway.id })),
      };

      await page.setViewportSize({ width: 390, height: 844 });
      await open(scheduled.id);
      await page.getByTestId('email-delete').click();
      await page.getByRole('dialog').waitFor();
      const phone = await dialogShown(page);
      await shoot(page, 'scheduled-dialog-390');
      await page.getByTestId('email-delete-close').click().catch(() => undefined);
      const draft2 = await filedDraft(h, expect, `${SPRING} on a phone`);
      await open(draft2.id);
      await page.getByTestId('email-delete').click();
      await page.getByRole('dialog').waitFor();
      const phoneDraft = await dialogShown(page);
      await shoot(page, 'draft-dialog-390');
      seen['phone'] = { going: { onScreen: phone.onScreen, closeInside: phone.closeInside, sideways: phone.sideways }, draft: { onScreen: phoneDraft.onScreen, confirmInside: phoneDraft.confirmInside, sideways: phoneDraft.sideways } };
    } finally {
      await page.context().close().catch(() => undefined);
    }
    const words = (o: unknown) => (o as { text: string }).text;
    const layout = (o: unknown) => {
      const d = o as { open: boolean; onScreen: boolean | null; confirmInside: boolean | null; closeInside: boolean | null; sideways: boolean };
      return { open: d.open, onScreen: d.onScreen, confirm: d.confirmInside, close: d.closeInside, sideways: d.sideways };
    };
    const tally = {
      draft: { words: words(seen['draft dialog']), layout: layout(seen['draft dialog']) },
      afterConfirm: seen['after confirm'],
      afterUndo: seen['after undo'],
      scheduled: { words: words(seen['scheduled']), layout: layout(seen['scheduled']), closed: (seen['scheduled'] as { closed: boolean }).closed, unchanged: (seen['scheduled'] as { unchanged: boolean }).unchanged },
      sent: { words: words(seen['sent']), layout: layout(seen['sent']), closed: (seen['sent'] as { closed: boolean }).closed, unchanged: (seen['sent'] as { unchanged: boolean }).unchanged },
      paused: { words: words(seen['paused']) },
      partway: seen['cancelled partway'],
      phone: seen['phone'],
    };
    console.log(`EMAIL-CAMPAIGN-DELETE screen ${JSON.stringify(tally)}`);
    expect.equal(
      {
        draft: { says: /Delete campaign/.test(tally.draft.words) && /trash/.test(tally.draft.words), layout: tally.draft.layout },
        afterConfirm: tally.afterConfirm,
        afterUndo: tally.afterUndo,
        scheduled: { says: /can't be deleted/.test(tally.scheduled.words) && /Cancel it first/.test(tally.scheduled.words), layout: tally.scheduled.layout, closed: tally.scheduled.closed, unchanged: tally.scheduled.unchanged },
        sent: { says: /can't be deleted/.test(tally.sent.words) && /Sent campaigns are kept/.test(tally.sent.words) && /folder/.test(tally.sent.words), layout: tally.sent.layout, closed: tally.sent.closed, unchanged: tally.sent.unchanged },
        partway: tally.partway,
        paused: { saysPaused: /paused/i.test(tally.paused.words) && !/scheduled or sending/.test(tally.paused.words) },
        phone: tally.phone,
      },
      {
        draft: { says: true, layout: { open: true, onScreen: true, confirm: true, close: null, sideways: false } },
        afterConfirm: { onList: 0, get: 'not_found', url: '?type=email' },
        afterUndo: { onList: 1, get: 'ok' },
        scheduled: { says: true, layout: { open: true, onScreen: true, confirm: null, close: true, sideways: false }, closed: true, unchanged: true },
        sent: { says: true, layout: { open: true, onScreen: true, confirm: null, close: true, sideways: false }, closed: true, unchanged: true },
        partway: { offered: true, refusalShown: true, noToolNames: true, stays: true, get: 'ok' },
        paused: { saysPaused: true },
        phone: { going: { onScreen: true, closeInside: true, sideways: false }, draft: { onScreen: true, confirmInside: true, sideways: false } },
      },
      'the Campaign screen deletes a draft with Undo and says why for one going or sent',
    );
    return tally;
  },
};

export default checks;
export { DELETE, MINUTE };
