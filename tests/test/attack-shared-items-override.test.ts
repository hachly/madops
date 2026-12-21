// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { afterAll, beforeAll, describe, expect, it } from 'vitest';
import type { Driver, Harness, Outcome } from '../src/index.ts';
import { acct, bootShared, code, copyIn, inSub, itemNow, ok, pushNow, sub, type ItemOut, type PushOut } from './attack-shared.ts';

let h: Harness;
beforeAll(async () => {
  h = await bootShared({ engine: true });
}, 10 * 60_000);
afterAll(async () => {
  await h.close();
});

const ACME_ADMIN = 'Acme Admin';
const ACME_USER = 'Acme User';

const admin = (): Driver => inSub(h, 'Acme', ACME_ADMIN);
const acmeUser = (): Driver => inSub(h, 'Acme', ACME_USER);

type Rule = 'edit' | 'undo' | 'no-right' | 'locked';

const BRANCH: Record<Rule, string> = { edit: '', undo: ' Downtown', 'no-right': ' Uptown', locked: ' Riverside' };

interface Kind {
  label: string;
  kind: string;
  tool: string;
  name: string;
  key?: string;
  v1: unknown;
  v2: unknown;
  edit: (copyId: string, name: string) => Promise<Record<string, unknown>>;
  read: (copyId: string) => Promise<unknown>;
  placed: (name: string) => unknown;
  edited: (name: string) => unknown;
  fixed: readonly Rule[];
  openToUser?: (copyId: string) => Promise<void>;
}

const stages = (...names: string[]) => ({ stages: names.map((name) => ({ key: name.toLowerCase().replace(/\s+/g, '-'), name })) });
const tagging = (tag: string) => ({ type: 'marketing', draft: { format: 1, triggers: [], steps: [{ id: 'tag', kind: 'tags', action: 'add', tags: [tag], next: null }], settings: {} } });
const NEW_CONTACTS = { type: 'number', title: 'New Contacts', metric: 'contacts.new' };
const task = (title: string, dueAfterDays: number) => ({ title, dueAfterDays, role: 'Account manager', parent: null, waitsOn: [], status: 'To do' });

async function readAs<T>(tool: string, input: Record<string, unknown>, what: string): Promise<T> {
  return ok<T>(await admin().call(tool, input), what);
}

const nameOf = (tool: string) => async (id: string) => (await readAs<{ name: string }>(tool, { id }, `reading Acme's copy through ${tool}`)).name;
const same = (name: string) => name;
const forAcme = (name: string) => `${name} for Acme`;
const rename = (id: string, name: string) => Promise.resolve({ id, name: forAcme(name) });
const stageNames = async (id: string) => (await readAs<{ stages: { name: string }[] }>('pipelines.get', { id }, "reading Acme's pipeline")).stages.map((s) => s.name);

const PIPELINE: Kind = {
  label: 'pipeline',
  kind: 'pipeline',
  tool: 'pipelines.update',
  name: 'Sales',
  v1: stages('New', 'Proposal', 'Won back'),
  v2: stages('New', 'Proposal', 'Won back', 'Lost'),
  edit: async (id) => {
    const p = await readAs<{ stages: { id: string; name: string }[] }>('pipelines.get', { id }, "reading Acme's copy");
    return { id, stages: [...p.stages.map((s) => ({ id: s.id, name: s.name })), { name: 'Site visit' }] };
  },
  read: stageNames,
  placed: () => ['New', 'Proposal', 'Won back'],
  edited: () => ['New', 'Proposal', 'Won back', 'Site visit'],
  fixed: ['edit', 'undo'],
};

const WORKFLOW: Kind = {
  label: 'workflow',
  kind: 'workflow',
  tool: 'workflows.update',
  name: 'Spring welcome',
  v1: tagging('Spring promo'),
  v2: tagging('Summer promo'),
  edit: rename,
  read: nameOf('workflows.get'),
  placed: same,
  edited: forAcme,
  fixed: ['edit', 'undo', 'no-right'],
};

const CALENDAR: Kind = {
  label: 'calendar',
  kind: 'calendar',
  tool: 'calendars.update',
  name: 'Intro call',
  v1: { name: 'Intro call', timeZone: 'Europe/London', durationMinutes: 30 },
  v2: { name: 'Intro call', timeZone: 'Europe/London', durationMinutes: 45 },
  edit: rename,
  read: nameOf('calendars.get'),
  placed: same,
  edited: forAcme,
  fixed: ['edit', 'undo'],
};

const ROLE: Kind = {
  label: 'role',
  kind: 'role',
  tool: 'roles.update',
  name: 'Front desk',
  v1: { rights: { contacts: ['view', 'create'] } },
  v2: { rights: { contacts: ['view', 'create', 'edit'] } },
  edit: rename,
  read: async (id) => (await readAs<{ roles: { id: string; name: string }[] }>('roles.list', {}, "reading Acme's Roles")).roles.find((r) => r.id === id)?.name,
  placed: same,
  edited: forAcme,
  fixed: ['edit', 'undo'],
};

const CUSTOM_VALUE: Kind = {
  label: 'custom-value',
  kind: 'custom-value',
  tool: 'custom-values.update',
  name: 'Opening hours',
  v1: { value: 'Mon to Fri, 9am to 5pm' },
  v2: { value: 'Mon to Fri, 8am to 6pm' },
  edit: (id) => Promise.resolve({ id, value: 'Mon to Sat, 9am to 1pm' }),
  read: async (id) => (await readAs<{ value: string }>('custom-values.get', { id }, "reading Acme's custom value")).value,
  placed: () => 'Mon to Fri, 9am to 5pm',
  edited: () => 'Mon to Sat, 9am to 1pm',
  fixed: ['edit', 'undo'],
};

const DUPLICATES: Kind = {
  label: 'setting (contacts.duplicates)',
  kind: 'setting',
  tool: 'contacts.settings.update',
  name: 'Duplicate rules',
  key: 'contacts.duplicates',
  v1: { value: 'not-allowed' },
  v2: { value: 'not-allowed' },
  edit: () => Promise.resolve({ duplicates: 'allowed' }),
  read: async () => (await readAs<{ duplicates: string }>('contacts.settings.get', {}, "reading Acme's duplicate rule")).duplicates,
  placed: () => 'not-allowed',
  edited: () => 'allowed',
  fixed: ['edit', 'undo'],
};

const DATE_FORMAT: Kind = {
  label: 'setting (general.date-format)',
  kind: 'setting',
  tool: 'settings.general.set',
  name: 'Date format',
  key: 'general.date-format',
  v1: { value: 'day-month-year' },
  v2: { value: 'month-day-year' },
  edit: () => Promise.resolve({ key: 'general.date-format', value: 'year-month-day' }),
  read: async () => (await readAs<{ value: unknown }>('settings.get', { key: 'general.date-format' }, "reading Acme's date format")).value,
  placed: () => 'day-month-year',
  edited: () => 'year-month-day',
  fixed: ['edit', 'undo'],
};

const TIME_ZONE: Kind = {
  label: 'setting (general.time-zone) through clients.update',
  kind: 'setting',
  tool: 'clients.update',
  name: 'Time zone',
  key: 'general.time-zone',
  v1: { value: 'Europe/London' },
  v2: { value: 'America/New_York' },
  edit: () => Promise.resolve({ id: sub(h, 'Acme'), timeZone: 'Europe/Paris' }),
  read: async () => (await readAs<{ timeZone: string }>('clients.get', { id: sub(h, 'Acme') }, "reading Acme's time zone")).timeZone,
  placed: () => 'Europe/London',
  edited: () => 'Europe/Paris',
  fixed: ['edit', 'undo', 'no-right', 'locked'],
};

const CAMPAIGN_TEMPLATE: Kind = {
  label: 'campaign-template',
  kind: 'campaign-template',
  tool: 'campaign-templates.update',
  name: 'Weekly tip',
  v1: { text: 'Tip: book your spring tune-up before the rush.' },
  v2: { text: 'Tip: book your summer tune-up before the rush.' },
  edit: (id) => Promise.resolve({ id, definition: { text: 'Acme tip: spring tune-ups are 10% off this week.' } }),
  read: async (id) => (await readAs<{ definition: { text: string } }>('campaign-templates.get', { id }, "reading Acme's template")).definition.text,
  placed: () => 'Tip: book your spring tune-up before the rush.',
  edited: () => 'Acme tip: spring tune-ups are 10% off this week.',
  fixed: ['edit', 'undo', 'no-right'],
};

const DASHBOARD: Kind = {
  label: 'dashboard',
  kind: 'dashboard',
  tool: 'dashboards.update',
  name: 'Client overview',
  v1: { name: 'Client overview', widgets: [NEW_CONTACTS] },
  v2: { name: 'Client overview', widgets: [NEW_CONTACTS, { ...NEW_CONTACTS, title: 'New Contacts again' }] },
  edit: rename,
  read: async (id) => (await readAs<{ dashboard: { name: string } }>('dashboards.get', { id }, "reading Acme's dashboard")).dashboard.name,
  placed: same,
  edited: forAcme,
  fixed: ['edit', 'undo', 'no-right'],
  openToUser: async (id) => {
    ok(await admin().call('dashboards.share', { id, wholeSubAccount: 'edit' }), "Acme's Admin sharing the copy with Acme to edit");
  },
};

const FORM: Kind = {
  label: 'form',
  kind: 'form',
  tool: 'sites.forms.update',
  name: 'Request a quote',
  v1: { fields: [{ label: 'Name', type: 'text' }, { label: 'Phone', type: 'text' }] },
  v2: { fields: [{ label: 'Name', type: 'text' }, { label: 'Phone', type: 'text' }, { label: 'Preferred day', type: 'text' }] },
  edit: rename,
  read: nameOf('sites.forms.get'),
  placed: same,
  edited: forAcme,
  fixed: ['edit', 'undo', 'no-right', 'locked'],
};

const PROJECT_TEMPLATE: Kind = {
  label: 'project-template',
  kind: 'project-template',
  tool: 'projects.templates.update',
  name: 'Client onboarding',
  v1: { roles: ['Account manager'], tasks: [task('Kick-off call', 1)] },
  v2: { roles: ['Account manager'], tasks: [task('Kick-off call', 1), task('Send the welcome pack', 2)] },
  edit: rename,
  read: nameOf('projects.templates.get'),
  placed: same,
  edited: forAcme,
  fixed: ['edit', 'undo', 'no-right', 'locked'],
};

const KINDS: readonly Kind[] = [PIPELINE, WORKFLOW, CALENDAR, ROLE, CUSTOM_VALUE, DUPLICATES, DATE_FORMAT, TIME_ZONE, CAMPAIGN_TEMPLATE, DASHBOARD, FORM, PROJECT_TEMPLATE];

async function linkedToAcme(k: Kind, name: string, v1: unknown = k.v1): Promise<{ item: ItemOut; copyId: string }> {
  const owner = acct(h);
  const made = ok<ItemOut>(await owner.call('shared-items.create', { kind: k.kind, name, ...(k.key === undefined ? {} : { key: k.key }), definition: v1 }), `making Harbor's ${k.kind} '${name}'`);
  const linked = ok<{ item: ItemOut }>(await owner.call('shared-items.link', { id: made.id, subAccountIds: [sub(h, 'Acme')] }), `linking '${name}' to Acme`).item;
  const copy = copyIn(h, linked, 'Acme');
  if (copy?.state !== 'following') throw new Error(`Acme has no following copy of '${name}': ${JSON.stringify(linked.copies)}`);
  return { item: linked, copyId: copy.objectId };
}

async function stateIn(itemId: string): Promise<string | undefined> {
  return copyIn(h, await itemNow(h, itemId), 'Acme')?.state;
}

async function publish(item: ItemOut, definition: unknown): Promise<{ status: string; reason: string | null } | null> {
  const published = ok<{ push: PushOut | null }>(await acct(h).call('shared-items.publish', { id: item.id, definition }), 'Harbor publishing the next version');
  if (published.push === null) throw new Error('the publish started no push');
  const acme = (await pushNow(h, published.push.id)).results.find((r) => r.subAccountId === sub(h, 'Acme'));
  return acme === undefined ? null : { status: acme.status, reason: acme.reason };
}

const SKIPPED_AS_OVERRIDDEN = { status: 'skipped', reason: expect.stringMatching(/no longer follows|overridden/) as unknown };

async function editThenPublish(k: Kind, name: string): Promise<void> {
  const { item, copyId } = await linkedToAcme(k, name);
  ok(await admin().call(k.tool, await k.edit(copyId, name)), `editing Acme's copy of '${name}' through ${k.tool}`);
  const afterEdit = await stateIn(item.id);
  const push = await publish(item, k.v2);
  expect({ afterEdit, afterPush: await stateIn(item.id), copy: await k.read(copyId), push }).toEqual({
    afterEdit: 'overridden',
    afterPush: 'overridden',
    copy: k.edited(name),
    push: SKIPPED_AS_OVERRIDDEN,
  });
}

async function editThenUndo(k: Kind, name: string): Promise<void> {
  const { item, copyId } = await linkedToAcme(k, name);
  const edit = await admin().call(k.tool, await k.edit(copyId, name));
  ok(edit, `Acme's Admin editing its copy of '${name}' through ${k.tool}`);
  const entryId = edit.ok ? edit.operation?.entryId : undefined;
  if (entryId === undefined) throw new Error(`the edit through ${k.tool} names no Activity log entry`);
  const afterEdit = await stateIn(item.id);
  ok(await admin().call('activity-log.undo', { entryId }), 'undoing the edit');
  expect({ afterEdit, afterUndo: await stateIn(item.id), copy: await k.read(copyId) }).toEqual({ afterEdit: 'overridden', afterUndo: 'following', copy: k.placed(name) });
}

async function refused(k: Kind, name: string, item: ItemOut, copyId: string, outcome: Outcome): Promise<void> {
  expect({ code: code(outcome), copy: await k.read(copyId), state: await stateIn(item.id) }).toEqual({ code: 'forbidden', copy: k.placed(name), state: 'following' });
}

async function editWithoutTheRight(k: Kind, name: string): Promise<void> {
  const { item, copyId } = await linkedToAcme(k, name);
  await k.openToUser?.(copyId);
  await refused(k, name, item, copyId, await acmeUser().call(k.tool, await k.edit(copyId, name)));
}

async function editLocked(k: Kind, name: string): Promise<void> {
  const { item, copyId } = await linkedToAcme(k, name);
  ok(await acct(h).call('shared-items.lock', { id: item.id, locked: true }), `Harbor locking '${name}'`);
  await refused(k, name, item, copyId, await admin().call(k.tool, await k.edit(copyId, name)));
}

const TITLES: Record<Rule, string> = {
  edit: "a Sub-account Admin's edit of an unlocked linked copy overrides it, keeps the edit, and the next push skips it",
  undo: "undoing a Sub-account Admin's edit of a linked copy puts it back from overridden to following, as placed",
  'no-right': 'a Sub-account User without the right to override a linked copy is refused editing it, and the copy stays as placed',
  locked: "a locked linked copy refuses the Sub-account Admin's edit, and stays as placed",
};

const RUNS: Record<Rule, (k: Kind, name: string) => Promise<void>> = { edit: editThenPublish, undo: editThenUndo, 'no-right': editWithoutTheRight, locked: editLocked };

for (const k of KINDS) {
  describe(k.label, () => {
    for (const rule of ['edit', 'undo', 'no-right', 'locked'] as const) {
      it(`${k.fixed.includes(rule) ? 'regression: ' : ''}${k.label}: ${TITLES[rule]}`, () => RUNS[rule](k, k.name + BRANCH[rule]));
    }
  });
}

let people = 0;

async function runStep(name: string, step: Record<string, unknown>): Promise<void> {
  const d = admin();
  const definition = { format: 1, triggers: [], steps: [{ ...step, id: 'act', next: null }], settings: {} };
  const wf = ok<{ id: string }>(await d.call('workflows.create', { name, type: 'marketing', from: definition }), `making the workflow '${name}'`);
  ok(await d.call('workflows.publish', { id: wf.id }), `publishing '${name}'`);
  const contact = ok<{ id: string }>(await d.call('contacts.create', { firstName: 'Maya', lastName: 'Okafor', email: `maya.okafor${++people}@example.com` }), 'a Contact to enrol');
  const enrolled = ok<{ enrollments: { id: string }[] }>(await d.call('workflows.enrol', { workflowId: wf.id, recordIds: [contact.id] }), `enrolling her in '${name}'`);
  const id = enrolled.enrollments[0]?.id;
  if (id === undefined) throw new Error(`'${name}' enrolled no one: ${JSON.stringify(enrolled)}`);
  const until = Date.now() + 60_000;
  for (;;) {
    await h.engine?.settle();
    const run = ok<{ status: string }>(await d.call('workflows.enrollments.get', { id }), 'reading the Enrollment');
    if (run.status !== 'active') {
      if (run.status !== 'finished') throw new Error(`'${name}' ended without finishing: ${JSON.stringify(run)}`);
      return;
    }
    if (Date.now() > until) throw new Error(`'${name}' is still running: ${JSON.stringify(run)}`);
    await new Promise((resolve) => setTimeout(resolve, 200));
  }
}

const pipelineNamed = async (id: string) => (await readAs<{ name: string }>('pipelines.get', { id }, "reading Acme's pipeline")).name;

describe('who overrides a linked copy, and what never does', () => {
  it("regression: an Operator's edit of a linked copy, whose change access holds no right to override it, is refused, and the copy stays as placed", async () => {
    const operator = h.operator('Harbor', { subAccount: 'Acme', subAccounts: ['Acme'], mode: 'change' }).drivers[0];
    if (operator === undefined) throw new Error('the Operator session has no driver');
    const { item, copyId } = await linkedToAcme(CAMPAIGN_TEMPLATE, 'Monthly offer');
    await refused(CAMPAIGN_TEMPLATE, 'Monthly offer', item, copyId, await operator.call(CAMPAIGN_TEMPLATE.tool, await CAMPAIGN_TEMPLATE.edit(copyId, 'Monthly offer')));
  });

  it("a key's edit of an unlocked linked copy leaves it following, and the next push replaces the edit", async () => {
    const made = ok<{ key: { id: string }; secret: string }>(
      await admin().call('keys.create', { name: 'Front desk sync', kind: 'scoped', rights: { settings: ['view', 'edit', 'manage-settings'] } }),
      "Acme's Admin making a key",
    );
    const key = h.app({ id: made.key.id, secret: made.secret }, { subAccount: 'Acme' }).driver('rest');
    const { item, copyId } = await linkedToAcme(CUSTOM_VALUE, 'Weekend hours');
    ok(await key.call('custom-values.update', { id: copyId, value: 'Sat 10am to 2pm' }), 'the key editing the copy');
    const afterEdit = await stateIn(item.id);
    const push = await publish(item, CUSTOM_VALUE.v2);
    expect({ afterEdit, afterPush: await stateIn(item.id), copy: await CUSTOM_VALUE.read(copyId), push: push?.status }).toEqual({
      afterEdit: 'following',
      afterPush: 'following',
      copy: 'Mon to Fri, 8am to 6pm',
      push: 'updated',
    });
  });

  it("regression: a person's snapshots.apply that replaces a linked copy overrides it, keeps the replacement, and the next push skips it", async () => {
    const { item, copyId } = await linkedToAcme(PIPELINE, 'Bookings', stages('Enquiry', 'Booked'));
    ok(
      await admin().call('snapshots.apply', { starterId: 'salon', subAccountIds: [sub(h, 'Acme')], replace: [{ subAccountId: sub(h, 'Acme'), kind: 'pipeline', name: 'Bookings' }] }),
      "Acme's Admin applying the salon starter over 'Bookings'",
    );
    const afterApply = await stateIn(item.id);
    const push = await publish(item, stages('Enquiry', 'Booked', 'Lost'));
    expect({ afterApply, afterPush: await stateIn(item.id), copy: await stageNames(copyId), push }).toEqual({
      afterApply: 'overridden',
      afterPush: 'overridden',
      copy: ['Enquiry', 'Booked', 'Regular'],
      push: SKIPPED_AS_OVERRIDDEN,
    });
  });

  it('a snapshots.apply a workflow runs replaces a linked copy and leaves it following', async () => {
    const { item, copyId } = await linkedToAcme(PIPELINE, 'New patients', stages('Enquiry', 'Booked'));
    await runStep('Load the dentist starter', {
      kind: 'tool',
      tool: 'snapshots.apply',
      input: { starterId: 'dentist', subAccountIds: [sub(h, 'Acme')], replace: [{ subAccountId: sub(h, 'Acme'), kind: 'pipeline', name: 'New patients' }] },
    });
    expect({ copy: await stageNames(copyId), state: await stateIn(item.id) }).toEqual({ copy: ['Enquiry', 'Booked', 'Seen'], state: 'following' });
  });

  it("a workflow step's write to a linked copy leaves it following, and the next push replaces the write", async () => {
    const { item, copyId } = await linkedToAcme(PIPELINE, 'Service jobs');
    await runStep('Rename service jobs', { kind: 'tool', tool: 'pipelines.update', input: { id: copyId, name: 'Service visits' } });
    const afterStep = { copy: await pipelineNamed(copyId), state: await stateIn(item.id) };
    const push = await publish(item, PIPELINE.v2);
    expect({ afterStep, afterPush: await stateIn(item.id), copy: await pipelineNamed(copyId), push: push?.status }).toEqual({
      afterStep: { copy: 'Service visits', state: 'following' },
      afterPush: 'following',
      copy: 'Service jobs',
      push: 'updated',
    });
  });

  it("a person's change to a field the push never carries (a pipeline's visibility) leaves the copy following, and the next push updates it", async () => {
    const { item, copyId } = await linkedToAcme(PIPELINE, 'Renewals');
    ok(await admin().call('pipelines.visibility.set', { id: copyId, userIds: [h.world.user(ACME_ADMIN).id] }), "Acme's Admin limiting who sees 'Renewals'");
    const afterChange = await stateIn(item.id);
    const push = await publish(item, PIPELINE.v2);
    expect({ afterChange, afterPush: await stateIn(item.id), push: push?.status }).toEqual({ afterChange: 'following', afterPush: 'following', push: 'updated' });
  });

  it("the platform's job that unpublishes a Sub-account's Live AI agents once they are switched off leaves a linked agent copy following", async () => {
    const birch = inSub(h, 'Birch', 'Birch Admin');
    const agent = ok<{ id: string }>(await birch.call('live-ai-agents.create', { name: 'Front desk', greeting: 'Welcome to the front desk.', instructions: { prompt: 'Answer briefly.' } }), "Birch's agent 'Front desk'");
    ok(await birch.call('live-ai-agents.publish', { id: agent.id }), "publishing Birch's 'Front desk'");
    const shared = ok<{ sharedItemId: string; copies: { subAccountId: string; agentId: string }[] }>(
      await acct(h).call('live-ai-agents.share', { id: agent.id, fromSubAccountId: sub(h, 'Birch'), subAccountIds: [sub(h, 'Acme')] }),
      "Harbor linking 'Front desk' to Acme",
    );
    const copyId = shared.copies.find((c) => c.subAccountId === sub(h, 'Acme'))?.agentId;
    if (copyId === undefined) throw new Error(`Acme got no copy of 'Front desk': ${JSON.stringify(shared)}`);
    const status = async () => (await readAs<{ status: string }>('live-ai-agents.get', { id: copyId }, "reading Acme's copy of 'Front desk'")).status;
    const placed = { status: await status(), state: await stateIn(shared.sharedItemId) };
    if (placed.status !== 'live' || placed.state !== 'following') throw new Error(`Acme's copy of 'Front desk' is not a live, following copy: ${JSON.stringify(placed)}`);
    const switchLiveAgents = async (on: boolean) =>
      ok(await acct(h).call('clients.features.set', { target: { subAccountId: sub(h, 'Acme') }, features: { 'ai.live-agents': on } }), `Harbor switching Live AI agents ${on ? 'on' : 'off'} for Acme`);
    await switchLiveAgents(false);
    try {
      const until = Date.now() + 30_000;
      let now = await status();
      while (now === 'live' && Date.now() < until) {
        await h.engine?.settle();
        await new Promise((resolve) => setTimeout(resolve, 200));
        now = await status();
      }
      expect({ status: now, state: await stateIn(shared.sharedItemId) }).toEqual({ status: 'unpublished', state: 'following' });
    } finally {
      await switchLiveAgents(true);
    }
  });

  it("after a workflow step changed a linked copy, a person's change to a field the push never carries still leaves it following", async () => {
    const { item, copyId } = await linkedToAcme(PIPELINE, 'Referrals');
    await runStep('Rename referrals', { kind: 'tool', tool: 'pipelines.update', input: { id: copyId, name: 'Referral leads' } });
    const afterStep = { copy: await pipelineNamed(copyId), state: await stateIn(item.id) };
    ok(await admin().call('pipelines.visibility.set', { id: copyId, userIds: [h.world.user(ACME_ADMIN).id] }), "Acme's Admin limiting who sees it");
    const afterChange = await stateIn(item.id);
    const push = await publish(item, PIPELINE.v2);
    expect({ afterStep, afterChange, afterPush: await stateIn(item.id), push: push?.status }).toEqual({
      afterStep: { copy: 'Referral leads', state: 'following' },
      afterChange: 'following',
      afterPush: 'following',
      push: 'updated',
    });
  });
});
