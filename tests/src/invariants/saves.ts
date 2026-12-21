// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { newId } from '@mados/shared';
import { sameValue, type AnyTool } from '@mados/tools';
import type { Outcome } from '../drivers.ts';
import { arrange, entries, examplesIfNone, linesOf, property, withReferences, type CheckContext } from './checks.ts';
import { inputArbitrary, referenceFields, requiredInputFields } from './arbitrary.ts';
import { answeredIn, fieldsFor } from './plan.ts';
import { CheckFailure, describe, must, normalise } from './probe.ts';

type Input = Record<string, unknown>;

export const REPEAT_REFUSED: Readonly<Record<string, string | ((input: Input, second: Outcome) => boolean)>> = {
  'billing.invoices.pay': 'Paying an invoice already paid would charge the card a second time.',
  'payments.products.create': (input, second) => {
    const seo = input['seo'];
    if (typeof seo !== 'object' || seo === null || !('handle' in seo) || typeof seo.handle !== 'string') return second.ok;
    return !second.ok && second.error.code === 'invalid_input' && second.error.fields?.length === 1 && second.error.fields[0]?.path === 'seo.handle';
  },
  'opportunities.create': 'A Sub-account allows one open Opportunity per Contact in a pipeline unless opportunities.settings.update turns severalOpen on, so the same Contact in the same pipeline again is refused naming the first.',
  'payments.checkouts.complete': 'Completing a checkout already paid would charge the buyer a second time; it is refused ("This checkout is already paid.").',
  'payments.refunds.create': 'A refund sent again would return money a second time; once nothing is left to refund it is refused.',
  'payments.subscriptions.retry': 'A retry charges the past-due renewal on the saved card: once it is paid, nothing is left to retry, and sent again it is refused rather than charging a second time.',
  'payments.invoices.pay': 'Paying an invoice already paid would charge the card a second time.',
  'reviews.report': "A review is reported to its site once: reporting it again is refused naming when it was (reputation.review.report.ac3), so the site never files a second report.",
  'snapshots.update-applied': 'Bringing Sub-accounts up to a version they already run is refused as there being nothing to update, naming subAccountIds, and changes nothing (snapshots.update.ac7).',
  'sites.studio.ask': 'An ask sent again with the version its first send saved over is refused as a stale version, naming version, and changes nothing: a repeat never starts a second paid answer.',
  'sites.canvas.edit': 'A batch sent again with the version its first send saved over is refused as a stale version, naming expectedVersion, and changes nothing: an append, move or duplicate is never applied twice.',
  'mailboxes.connect': "Gmail's consent code is used once: the same code sent again is refused by Google, as a sign-in link is followed once, so a second connect needs a new consent.",
  'email-senders.create': 'A sender address is unique in its place: the same address added again is refused naming it, so a place never holds two senders of one address.',
  'payments.orders.fulfil': 'Fulfilling marks that many more of a line shipped: sent again, it asks for items the line no longer has unfulfilled, and is refused naming how many were ordered and fulfilled, so a retried shipment is never counted twice.',
  'sites.projects.generate': 'Each confirmed call starts another paid AI draft (it is not one ask held twice), and at most 3 run at once in a Sub-account: sent again while 3 are being written, it is refused naming sites.generations.list until one is done.',
  'payments.inventory.adjust': 'A change is relative: sent again it is another change, not the same ask already holding, so taking 6 off a stock of 10 twice asks for 12 and the second is refused ("Stock cannot go below zero"), as stock never goes below zero.',
  'phone-numbers.buy': 'A number is bought once: buying again one the Sub-account already holds is refused before the carrier is asked.',
  'calendars.bookings.create': 'A booking sent again must not book the Contact twice at that time, nor another User of the pool instead (calendars.book.ac8).',
  'auth.mfa.enrol': 'A second enrolment replaces the factor the first set up, which needs a code from it (proof), so a stolen session cannot swap the second factor or the recovery codes.',
  'calendars.connections.connect': "A sign-in code from the calendar's own sign-in works once and its state is used once, so a code and state seen in a browser's address connect nothing a second time.",
  'relay-connection.finish': "A connect's state is used once and a relay takes a code once, so a code and state seen in a browser's address connect nothing a second time.",
  'brands.create': 'A second Brand of the same name: Brand names tell them apart in every picker.',
  'calendars.statuses.create': 'A second booking status of the same name.',
  'call-outcomes.create': 'A second call outcome of the same name.',
  'conversations.snippets.create': 'A second snippet of the same name, which is how a snippet is picked.',
  'conversations.views.save': 'A second inbox view of the same name for the same User.',
  'custom-fields.create': 'A second field of the same name, whose merge field would then be ambiguous.',
  'custom-values.create': 'A second custom value of the same name, whose merge field would then be ambiguous.',
  'email-domains.create': 'The domain is added once per Sub-account.',
  'payments.coupons.create': 'A coupon code is what a buyer types, so it names one coupon.',
  'client-plans.coupons.create': 'A Client plan coupon code is what a signing-up client types, so it names one coupon on its plan.',
  'records.link-labels.create': 'A second link label of the same name between the same kinds.',
  'records.smart-lists.save': 'A second smart list of the same name for the same User.',
  'roles.create': 'A second Role of the same name.',
  'tags.create': 'A second tag of the same name.',
  'workflows.folders.create': 'A second folder of the same name in the same folder.',
  'records.files.folders.create': 'A second file folder of the same name in the same place.',
  'custom-objects.create': 'A second custom object of the same plural name, which names its records everywhere.',
  'custom-objects.update': 'Fields it adds are added again, under names the first call took.',
  'whatsapp-templates.create': 'WhatsApp takes one template of a name and language per number.',
  'brands.domains.add': 'A domain belongs to one Brand only.',
  'sending-businesses.create': 'A Sub-account has one Sending business; sending-businesses.update changes it.',
  'sites.pages.create': "A page's address names one page on its site; a second page at it is refused (sites.page.manage.ac3).",
  'sites.blog.posts.create': "A post's slug names one post on its blog; a second post at a slug given is refused (sites.blog.seo.ac3).",
  'memberships.communities.create': 'A second community group of the same name in a portal: group names are unique within a portal (memberships.community.create.ac3).',
  'prospects.create': 'A second prospect of the same business (the same search result, or by hand the same name in the same city) is refused naming the first, so outreach never reaches one business twice (marketing.prospect.find.ac4).',
};

export const savesAnObject = (tool: AnyTool): boolean =>
  tool.principals.includes('user') &&
  tool.actionClass === 'reversible' &&
  tool.permission.action !== 'create' &&
  referenceFields(tool).some((field) => answeredIn(tool, field) !== null);

const answersTheObject = (tool: AnyTool, input: Input, data: unknown): boolean =>
  data !== null &&
  typeof data === 'object' &&
  referenceFields(tool).every((field) => {
    const at = answeredIn(tool, field);
    return at === null || (data as Input)[at] === input[field];
  });

function repeatAnswered(tool: AnyTool, input: Input, second: Outcome): boolean {
  const rule = REPEAT_REFUSED[tool.name];
  if (typeof rule === 'function') return rule(input, second);
  return second.ok || second.error.code === 'not_found' || typeof rule === 'string';
}

export async function unchangedSave(ctx: CheckContext): Promise<void> {
  const { h, probe, plan } = ctx;
  const { tool } = plan;
  const reader = plan.observer.reader;
  if (!reader) return;
  const owner = probe.owner(plan).driver('rest');
  const accountId = probe.harbor.id;
  await property(ctx, inputArbitrary(tool), async (raw) => {
    let object: Input | null;
    try {
      object = await arrange(probe, plan, [], raw);
    } catch (error) {
      if (error instanceof CheckFailure) return;
      throw error;
    }
    if (!object) return;
    const readerInput = fieldsFor(requiredInputFields(reader.tool), object);
    if (!readerInput) return;
    const read = await owner.call(reader.tool.name, readerInput);
    if (!read.ok || read.data === null || typeof read.data !== 'object') return;
    const current = read.data as Input;
    const references = withReferences({}, plan, object);
    const values = Object.fromEntries(Object.keys(tool.input.shape).flatMap((key) => (key in references ? [] : key in current ? [[key, current[key]]] : [])));
    const input = { ...values, ...references };
    if (!requiredInputFields(tool).every((field) => field in input) || !tool.input.safeParse(input).success) return;
    const first = await owner.call(tool.name, input);
    if (!first.ok || !answersTheObject(tool, input, first.data)) return;
    const operationId = newId();
    const second = await owner.call(tool.name, input, { operationId });
    must(
      repeatAnswered(tool, input, second),
      `${tool.name}, sent the values ${reader.tool.name} shows a second time, was refused: a save of what is saved is kept, not refused (${describe(second)})`,
    );
    const { rows } = await h.pools.admin.query<{ changed: number }>(
      `SELECT count(*)::int AS changed FROM activity_log_lines l
       WHERE l.account_id = $1 AND l.before IS DISTINCT FROM l.after
         AND (l.entry_id = $2 OR l.xmin IN (
           SELECT op.xmin FROM tool_operations op WHERE op.account_id = $1 AND op.operation_id = $3 AND op.tool = $4
         ))`,
      [accountId, second.ok ? second.operation?.entryId ?? null : null, operationId, tool.name],
    );
    const changed = rows[0]?.changed;
    must(
      changed === 0,
      `${tool.name}, sent the values ${reader.tool.name} shows a second time, logged ${changed} changed lines: a save of what is saved changes nothing (${describe(second)})`,
    );
  });
}

export async function repeatedWrite(ctx: CheckContext): Promise<void> {
  const { probe, plan } = ctx;
  const { tool } = plan;
  const owner = probe.owner(plan).driver('rest');
  let succeeded = 0;
  const run = async (raw: Input) => {
    let object: Input | null;
    try {
      object = await arrange(probe, plan, [], raw);
    } catch (error) {
      if (error instanceof CheckFailure) return;
      throw error;
    }
    const input = withReferences(raw, plan, object);
    const first = await owner.call(tool.name, input);
    if (!first.ok) return;
    succeeded++;
    const answered = first.data !== null && typeof first.data === 'object' ? (first.data as Input)['version'] : undefined;
    const again = 'version' in input && typeof answered === 'number' ? { ...input, version: answered } : input;
    const second = await owner.call(tool.name, again);
    must(
      repeatAnswered(tool, again, second),
      `${tool.name}, sent the same input a second time, was refused: a write whose ask already holds is kept, not refused (${describe(second)}; input ${describe(again)})`,
    );
  };
  await property(ctx, inputArbitrary(tool), run);
  await examplesIfNone(() => succeeded, ctx, run);
}

export async function repeatKept(ctx: CheckContext): Promise<void> {
  if (savesAnObject(ctx.plan.tool)) await unchangedSave(ctx);
  await repeatedWrite(ctx);
}

export interface ToolLookup {
  get(name: string): AnyTool | undefined;
}

export function settingsReaderOf(tool: AnyTool, tools: ToolLookup): AnyTool | null {
  if (!tool.principals.includes('user') || tool.nestedIn !== undefined || tool.actionClass === 'read') return null;
  if (!/\.(update|set)$/.test(tool.name) || tool.scope === 'account' || referenceFields(tool).length > 0) return null;
  if ('userId' in tool.input.shape) return null;
  const reader = tools.get(`${tool.name.replace(/\.[^.]+$/, '')}.get`);
  if (!reader || reader.actionClass !== 'read' || !reader.principals.includes('user') || requiredInputFields(reader).length > 0) return null;
  return reader;
}

async function freshSubAccount(h: CheckContext['h']): Promise<string> {
  const name = `Northgate Dental ${Math.random().toString(36).slice(2, 7)}`;
  if (h.registry.get('clients.create')) {
    const made = await h.as('Owner of Harbor', { subAccount: null }).driver('rest').call('clients.create', { name, timeZone: 'UTC' });
    must(made.ok, `a new client could not be made (${describe(made)})`);
    return made.ok ? (made.data as { id: string }).id : '';
  }
  const harbor = h.world.account('Harbor').id;
  const brand = h.world.brands.find((b) => b.accountId === harbor && b.isDefault);
  must(brand !== undefined, "Harbor has no default Brand to put a new Sub-account on");
  const { rows } = await h.pools.migrator.query<{ id: string }>('INSERT INTO sub_accounts (id, account_id, brand_id, name) VALUES (gen_random_uuid(), $1, $2, $3) RETURNING id', [harbor, brand?.id, name]);
  return rows[0]?.id ?? '';
}

export async function firstSaveKept(ctx: CheckContext): Promise<void> {
  const { h, plan } = ctx;
  const { tool } = plan;
  const reader = settingsReaderOf(tool, h.registry);
  if (!reader) return;
  const accountId = h.world.account('Harbor').id;
  const subAccountId = await freshSubAccount(h);
  const there = (await h.signedIn(h.world.user('Owner of Harbor').email, { subAccountId })).driver('rest');
  const read = await there.call(reader.name, {});
  if (!read.ok || read.data === null || typeof read.data !== 'object') return;
  const current = read.data as Input;
  const input = Object.fromEntries(Object.keys(tool.input.shape).flatMap((key) => (key in current ? [[key, current[key]]] : [])));
  if (Object.keys(input).length === 0 || !tool.input.safeParse(input).success) return;
  const seen = new Set((await entries(h, accountId)).map((entry) => entry.id));
  const saved = await there.call(tool.name, input);
  if (!saved.ok && saved.error.code === 'invalid_input' && /names fields it does not take/.test(saved.error.message)) return;
  must(saved.ok, `${tool.name}, sent in a new Sub-account the values ${reader.name} reads there with nothing saved, was refused: a save of what holds is kept (${describe(saved)})`);
  const added = (await entries(h, accountId)).filter((entry) => !seen.has(entry.id));
  const reread = await there.call(reader.name, {});
  if (reread.ok && !sameValue(normalise(reread.data), normalise(current))) return;
  let changed = 0;
  for (const entry of added) changed += await linesOf(h, accountId, entry.id);
  must(
    changed === 0,
    `${tool.name}, sent in a new Sub-account the values ${reader.name} reads there with nothing saved, logged ${changed} changed lines: a first save of what already holds is kept (${JSON.stringify(input).slice(0, 300)})`,
  );
  const off = Object.entries(input).flatMap(([key, value]): Input[] =>
    typeof value === 'boolean' ? [{ ...input, [key]: !value }] : typeof value === 'number' && Number.isInteger(value) ? [{ ...input, [key]: value + 1 }, { ...input, [key]: value - 1 }] : [],
  ).find((other) => tool.input.safeParse(other).success);
  if (!off) return;
  const before = new Set((await entries(h, accountId)).map((entry) => entry.id));
  const moved = await there.call(tool.name, off);
  if (!moved.ok) return;
  let logged = 0;
  for (const entry of (await entries(h, accountId)).filter((e) => !before.has(e.id))) logged += await linesOf(h, accountId, entry.id);
  must(logged > 0, `${tool.name}, sent in a new Sub-account one value off what ${reader.name} reads there, logged no change: a first save of something new is stored (${JSON.stringify(off).slice(0, 300)})`);
}
