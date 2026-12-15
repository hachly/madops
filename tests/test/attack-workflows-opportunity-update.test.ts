// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { mkdirSync, readdirSync, statSync } from 'node:fs';
import { join } from 'node:path';
import { fileURLToPath } from 'node:url';
import { newId } from '@mados/shared';
import { ROLE_ACTIONS } from '@mados/tools';
import { afterAll, beforeAll, beforeEach, describe, expect, it } from 'vitest';
import { acceptanceTemplate } from '../src/acceptance/index.ts';
import type { BrowserPage } from '../src/browser.ts';
import type { Driver, Outcome } from '../src/drivers.ts';
import { boot, type Harness } from '../src/index.ts';
import { importCsv } from './attack-contacts.ts';
import { approvalOf, connect } from './attack-prompt-injection.ts';
import { OWNER, code, ok, rest } from './attack-records.ts';
import { draft, key, live, manual, must, type Step } from './attack-workflows.ts';

const SLOW = 5 * 60_000;
const WAIT = 20_000;
const TAG = newId().slice(-5).toLowerCase();
const REASONS = ['Chose another clinic', 'Price', 'No reply'];
const GONE_REASON = 'Moved away';

let h: Harness;
let kimId = '';
let kimWas: { builtIn: 'owner' | 'admin' | 'user' } | { roleId: string } = { builtIn: 'user' };
let reasonsWere: string[] = [];
beforeAll(async () => {
  h = await boot({ template: await acceptanceTemplate(), engine: true });
  kimId = h.world.user('Kim').id;
  const was = await h.roles.roleOf(await h.tenant(OWNER, null), kimId);
  if (was?.id) kimWas = { roleId: was.id };
  else if (was?.builtIn === 'owner' || was?.builtIn === 'admin' || was?.builtIn === 'user') kimWas = { builtIn: was.builtIn };
  reasonsWere = ok<{ reasons: string[] }>(await owner().call('opportunities.lost-reasons.list', {}), "reading Acme's lost reasons").reasons;
  ok(await owner().call('opportunities.lost-reasons.update', { reasons: REASONS }), "setting Acme's lost reasons");
}, 10 * 60_000);
afterAll(async () => {
  if (h && kimId) await h.roles.assign(await h.tenant(OWNER, null), kimId, kimWas).catch(() => undefined);
  if (h) await owner().call('opportunities.lost-reasons.update', { reasons: reasonsWere }).catch(() => undefined);
  await h?.close();
});
let tests = 0;
beforeEach(() => {
  if (h) h.currentStep = `attack-workflows-opportunity-update.${++tests}`;
});

const owner = () => rest(h, OWNER);
const pause = (ms: number) => new Promise<void>((resolve) => setTimeout(resolve, ms));
const said = (outcome: Outcome) => (outcome.ok ? `ok ${JSON.stringify(outcome.data).slice(0, 500)}` : JSON.stringify(outcome.error).slice(0, 500));

interface Pipeline {
  id: string;
  name: string;
  stages: { id: string; name: string }[];
}

interface Opportunity {
  id: string;
  version: number;
  name: string;
  pipelineId: string;
  stageId: string;
  status: string;
  lostReason: string | null;
  source: string | null;
  contactId: string | null;
  value: { amountMicros: number };
}

async function pipeline(name: string, stages: string[] = ['Consultation', 'Treatment booked', 'Treatment done']): Promise<Pipeline> {
  const named = `${name} ${TAG}-${key('p')}`;
  return ok<Pipeline>(await owner().call('pipelines.create', { name: named, stages: stages.map((s) => ({ name: s })) }), `the pipeline ${named}`);
}

function stage(p: Pipeline, name: string): string {
  const found = p.stages.find((s) => s.name === name);
  must(found !== undefined, `the pipeline has no stage ${name}`);
  return found.id;
}

async function person(firstName: string, lastName: string, extra: Record<string, unknown> = {}): Promise<string> {
  const email = `${firstName}.${lastName}.${key('c')}@baysidedental.example`.toLowerCase();
  return ok<{ id: string }>(await owner().call('contacts.create', { firstName, lastName, email, ...extra }), `adding ${firstName} ${lastName}`).id;
}

async function deal(p: Pipeline, contactId: string, name: string, stageName = 'Consultation', extra: Record<string, unknown> = {}): Promise<Opportunity> {
  return ok<Opportunity>(await owner().call('opportunities.create', { name, pipelineId: p.id, stageId: stage(p, stageName), contactId, ...extra }), `adding ${name}`);
}

async function read(id: string): Promise<Opportunity | null> {
  const got = await owner().call('opportunities.get', { id });
  if (!got.ok && got.error.code === 'not_found') return null;
  return ok<Opportunity>(got, 'reading the Opportunity');
}

async function state(id: string): Promise<unknown> {
  const o = await read(id);
  return o === null ? 'in the trash' : { version: o.version, name: o.name, pipelineId: o.pipelineId, stageId: o.stageId, status: o.status, lostReason: o.lostReason, source: o.source, value: o.value.amountMicros };
}

const ENROLLED = '{{record.id}}';
const foundBy = (find: Step) => `{{steps.${find.id}.id}}`;
const updating = (id: string, input: Record<string, unknown>): Step => ({ id: key('upd'), kind: 'tool', tool: 'opportunities.update', input: { id, ...input } });
const moving = (id: string, pipelineId: string, stageId?: string): Step => ({ id: key('mv'), kind: 'tool', tool: 'opportunities.move', input: { id, pipelineId, ...(stageId === undefined ? {} : { stageId }) } });
const marking = (id: string, status: string, lostReason?: string): Step => ({ id: key('st'), kind: 'tool', tool: 'opportunities.status.set', input: { id, status, ...(lostReason === undefined ? {} : { lostReason }) } });
const removing = (id: string): Step => ({ id: key('rm'), kind: 'tool', tool: 'opportunities.delete', input: { id } });

function finding(next: Step | null, options: Record<string, unknown> = {}, none: Step | null = null): Step {
  return { id: key('find'), kind: 'find-opportunity', name: 'Find implant plan', status: 'open', ...options, branches: [{ id: 'found', next: next?.id ?? null }, { id: 'none', next: none?.id ?? null }] };
}

interface Entry {
  stepId: string | null;
  outcome: string;
  branch: string | null;
  reason: string | null;
  output?: unknown;
}

interface Enrollment {
  id: string;
  status: string;
  waitingOn: { kind: string } | null;
  log: Entry[];
}

const entryOf = (e: Enrollment, step: Step): Entry | undefined => e.log.filter((x) => x.stepId === step.id).at(-1);
const outcomes = (e: Enrollment, steps: Step[]) => steps.map((s) => entryOf(e, s)?.outcome ?? 'not reached');
const shown = (e: Enrollment) => JSON.stringify(e.log.map((x) => [x.stepId, x.outcome, x.branch, x.reason]));

async function settled(id: string, d: Driver = owner()): Promise<Enrollment> {
  let e: Enrollment | null = null;
  for (let i = 0; i < 80; i++) {
    await h.engine?.settle();
    e = ok<Enrollment>(await d.call('workflows.enrollments.get', { id }), 'reading the Enrollment');
    if (e.status !== 'active' || e.waitingOn !== null) break;
    await pause(250);
  }
  must(e !== null, 'no Enrollment read');
  return e;
}

async function through(workflowId: string, recordId: string): Promise<Enrollment> {
  const out = ok<{ enrollments: { id: string }[] }>(await owner().call('workflows.enrol', { workflowId, recordIds: [recordId] }), 'enrolling');
  const id = out.enrollments[0]?.id;
  must(id !== undefined, 'no Enrollment made');
  return settled(id);
}

describe('each acts on the Opportunity it names, and on no other', () => {
  it("on the one a Find step found: Rosa Delgado's implant plan is renamed, revalued, given a source, moved to Treatment booked and won, then removed, while her whitening (another pipeline) and Lena Okafor's implant plan stay as they were", async () => {
    const implants = await pipeline('Implants');
    const cosmetic = await pipeline('Cosmetic', ['Shade match', 'Whitening booked']);
    const rosa = await person('Rosa', 'Delgado');
    const lena = await person('Lena', 'Okafor');
    const plan = await deal(implants, rosa, 'Delgado implant plan', 'Consultation', { value: { amount: 4200 } });
    const whitening = await deal(cosmetic, rosa, 'Delgado whitening', 'Shade match', { value: { amount: 380 } });
    const theirs = await deal(implants, lena, 'Okafor implant plan', 'Consultation', { value: { amount: 3900 } });
    const others = async () => [await state(whitening.id), await state(theirs.id)];
    const before = await others();
    const upd = updating('', { name: '{{contact.last_name}} implant plan – signed', value: { amountMicros: 7_342_190_000 }, source: 'Spring open day' });
    const find = finding(upd, { pipelineId: implants.id });
    upd['input'] = { ...(upd['input'] as object), id: foundBy(find) };
    const mv = moving(foundBy(find), implants.id, stage(implants, 'Treatment booked'));
    const won = marking(foundBy(find), 'won');
    const e = await through((await live(h, manual([find, upd, mv, won]))).id, rosa);
    const changed = await read(plan.id);
    const rm = removing('');
    const again = finding(rm, { pipelineId: implants.id, status: 'any' });
    rm['input'] = { id: foundBy(again) };
    const r = await through((await live(h, manual([again, rm]))).id, rosa);
    expect(
      {
        run: outcomes(e, [find, upd, mv, won]),
        changed: changed && [changed.name, changed.value.amountMicros, changed.source, changed.stageId, changed.status],
        removal: outcomes(r, [again, rm]),
        plan: await read(plan.id),
        others: await others(),
      },
      `${shown(e)} ${shown(r)}`,
    ).toEqual({
      run: ['branched', 'done', 'done', 'done'],
      changed: ['Delgado implant plan – signed', 7_342_190_000, 'Spring open day', stage(implants, 'Treatment booked'), 'won'],
      removal: ['branched', 'done'],
      plan: null,
      others: before,
    });
  }, SLOW);

  it("on the enrolled one: Rosa's whitening is renamed, moved to another pipeline's stage and lost for Price, then removed, while her implant plan stays as it was", async () => {
    const implants = await pipeline('Implants');
    const cosmetic = await pipeline('Cosmetic', ['Shade match', 'Whitening booked']);
    const ortho = await pipeline('Orthodontics', ['Assessment', 'Aligners fitted']);
    const rosa = await person('Rosa', 'Delgado');
    const plan = await deal(implants, rosa, 'Delgado implant plan');
    const whitening = await deal(cosmetic, rosa, 'Delgado whitening', 'Shade match');
    const before = await state(plan.id);
    const steps = [updating(ENROLLED, { name: 'Delgado aligners', source: 'Referral from Dr Patel' }), moving(ENROLLED, ortho.id, stage(ortho, 'Aligners fitted')), marking(ENROLLED, 'lost', 'Price')];
    const e = await through((await live(h, manual(steps))).id, whitening.id);
    const changed = await read(whitening.id);
    const rm = removing(ENROLLED);
    const r = await through((await live(h, manual([rm]))).id, whitening.id);
    expect(
      {
        run: outcomes(e, steps),
        changed: changed && [changed.name, changed.source, changed.pipelineId, changed.stageId, changed.status, changed.lostReason],
        removal: outcomes(r, [rm]),
        whitening: await read(whitening.id),
        plan: await state(plan.id),
      },
      `${shown(e)} ${shown(r)}`,
    ).toEqual({
      run: ['done', 'done', 'done'],
      changed: ['Delgado aligners', 'Referral from Dr Patel', ortho.id, stage(ortho, 'Aligners fitted'), 'lost', 'Price'],
      removal: ['done'],
      whitening: null,
      plan: before,
    });
  }, SLOW);

  it("a Contact's own run on {{record.id}} changes nothing: each step is skipped, the Contact is not removed and her Opportunity stays as it was; a Find that found none hands the steps after it no Opportunity, and they change nothing", async () => {
    const implants = await pipeline('Implants');
    const rosa = await person('Rosa', 'Delgado');
    const nora = await person('Nora', 'Whitlock');
    const plan = await deal(implants, rosa, 'Delgado implant plan');
    const before = await state(plan.id);
    const steps = [updating(ENROLLED, { name: 'Renamed by mistake', source: 'Nowhere' }), moving(ENROLLED, implants.id, stage(implants, 'Treatment done')), marking(ENROLLED, 'abandoned'), removing(ENROLLED)];
    const e = await through((await live(h, manual(steps))).id, rosa);
    const upd = updating('', { name: 'Whitlock implant plan', source: 'Walk-in' });
    const find = finding(upd, { pipelineId: implants.id }, upd);
    upd['input'] = { ...(upd['input'] as object), id: foundBy(find) };
    const n = await through((await live(h, manual([find, upd]))).id, nora);
    const contact = await owner().call('contacts.get', { id: rosa });
    expect(
      { run: outcomes(e, steps), contact: code(contact), plan: await state(plan.id), none: [entryOf(n, find)?.branch, entryOf(n, upd)?.outcome], nora: (await implantsOf(implants, nora)).length },
      `${shown(e)} ${shown(n)}`,
    ).toEqual({ run: ['skipped', 'skipped', 'skipped', 'skipped'], contact: 'ok', plan: before, none: ['none', 'skipped'], nora: 0 });
  }, SLOW);

  it("regression: Update opportunity's name whose merge fields fill empty keeps the Opportunity's name and still sets the source, as the panel's hint says", async () => {
    const implants = await pipeline('Implants');
    const rosa = await person('Rosa', 'Delgado');
    const plan = await deal(implants, rosa, 'Delgado implant plan');
    const upd = updating(ENROLLED, { name: '{{contact.company_name}}', source: 'Spring open day' });
    const e = await through((await live(h, manual([upd]))).id, plan.id);
    const after = await read(plan.id);
    expect({ step: entryOf(e, upd)?.outcome, after: after && [after.name, after.source] }, shown(e)).toEqual({ step: 'done', after: ['Delgado implant plan', 'Spring open day'] });
  }, SLOW);

  it("a tool step's field that has a default (a block's title, 'Blocked'), filled empty by its merge fields, is left out so the default stands in: the block is made titled Blocked; typed, the block takes the typed title; typed empty, the publish stops naming the title", async () => {
    const sam = h.world.user('Sam').id;
    const rosa = await person('Rosa', 'Delgado');
    const at = (day: number, hour: number) => new Date(Date.UTC(2027, 2, 10 + day, hour)).toISOString();
    const block = (title: string, day: number): Step => ({ id: key('blk'), kind: 'tool', tool: 'calendars.blocks.create', input: { title, userId: sam, start: at(day, 12), end: at(day, 13), timeZone: 'Europe/London' } });
    const empty = block('{{contact.company_name}}', 0);
    const typed = block('{{contact.last_name}} consult cover', 1);
    const e = await through((await live(h, manual([empty, typed]))).id, rosa);
    const made = (step: Step) => entryOf(e, step)?.output as { id?: unknown; title?: unknown } | null | undefined;
    const stored = async (step: Step): Promise<string | null> => {
      const id = made(step)?.id;
      if (typeof id !== 'string') return null;
      const { rows } = await h.pools.admin.query<{ title: string }>("SELECT data->>'title' AS title FROM calendar_objects WHERE kind = 'calendar-block' AND id = $1", [id]);
      return rows[0]?.title ?? null;
    };
    const blank = block('', 2);
    const published = await owner().call('workflows.publish', { id: (await draft(h, manual([blank]))).id });
    expect(
      {
        empty: [entryOf(e, empty)?.outcome, made(empty)?.title ?? null, await stored(empty)],
        typed: [entryOf(e, typed)?.outcome, made(typed)?.title ?? null, await stored(typed)],
        typedEmpty: published.ok ? 'ok' : `${published.error.code}${JSON.stringify(published.error).includes(`${blank.id}.input.title`) ? ' naming the title' : ''}`,
      },
      `${shown(e)} ${published.ok ? '' : JSON.stringify(published.error)}`,
    ).toEqual({
      empty: ['done', 'Blocked', 'Blocked'],
      typed: ['done', 'Delgado consult cover', 'Delgado consult cover'],
      typedEmpty: 'invalid_input naming the title',
    });
  }, SLOW);

});

async function implantsOf(p: Pipeline, contactId: string): Promise<Opportunity[]> {
  return ok<{ opportunities: Opportunity[] }>(await owner().call('opportunities.list', { pipelineId: p.id, filter: { field: 'contactId', op: 'is', value: contactId }, limit: 50 }), 'listing').opportunities;
}

describe('a lost reason deleted after publishing', () => {
  it('skips the Change opportunity status step in words naming the reason, leaves the Opportunity open with no lost reason, and the run goes on', async () => {
    ok(await owner().call('opportunities.lost-reasons.update', { reasons: [...REASONS, GONE_REASON] }), 'adding the reason');
    const implants = await pipeline('Implants');
    const ben = await person('Ben', 'Ashworth');
    const plan = await deal(implants, ben, 'Ashworth bridge');
    const lost = marking(ENROLLED, 'lost', GONE_REASON);
    const after: Step = { id: key('note'), kind: 'note', body: 'Status step passed' };
    const wf = await live(h, manual([lost, after]));
    ok(await owner().call('opportunities.lost-reasons.update', { reasons: REASONS }), 'deleting the reason');
    const e = await through(wf.id, plan.id);
    const o = await read(plan.id);
    const reason = entryOf(e, lost)?.reason ?? '';
    expect({ step: entryOf(e, lost)?.outcome, names: reason.includes(`"${GONE_REASON}"`), status: o && [o.status, o.lostReason], next: entryOf(e, after)?.outcome }, shown(e)).toEqual({
      step: 'skipped',
      names: true,
      status: ['open', null],
      next: 'done',
    });
  }, SLOW);
});

describe("Remove this opportunity under an agent's Grant", () => {
  it('counts each removal once: with the agent at 98 deletes in 30 days, two runs remove their Opportunity and the third waits for a person, removing nothing, its request saying 100 were removed', async () => {
    const { driver } = await connect(h, 'Sam', { access: 'full', sendLimit: 'off' });
    const firsts = ['Maria', 'James', 'Priya', 'Tomas', 'Grace', 'Omar', 'Hannah', 'Daniel', 'Sofia', 'Kwame'];
    const lasts = ['Lopez', 'Carter', 'Raman', 'Novak', 'Bennett', 'Haddad', 'Fischer', 'Reyes', 'Moretti', 'Mensah'];
    const rows = Array.from({ length: 98 }, (_, i) => {
      const [first, last] = [firsts[i % 10] ?? 'Maria', lasts[Math.floor(i / 10)] ?? 'Lopez'];
      return `${first},${last},${first}.${last}.${key('a')}@baysidedental.example`.toLowerCase();
    });
    const job = await importCsv(owner(), ['firstName,lastName,email', ...rows].join('\n'), { firstName: 'firstName', lastName: 'lastName', email: 'email' });
    const ids = (job.results ?? []).map((r) => r.contactId ?? '').filter((id) => id !== '');
    expect(ids.length, 'guard: 98 Contacts imported').toBe(98);
    for (const id of ids) ok(await driver.call('contacts.delete', { id }), 'one of 98 deletes by the agent');
    const implants = await pipeline('Implants');
    const people = [await person('Rosa', 'Delgado'), await person('Lena', 'Okafor'), await person('Nora', 'Whitlock')];
    const plans = [];
    for (const [i, c] of people.entries()) plans.push(await deal(implants, c, `Implant plan ${i + 1}`));
    const rm = removing('');
    const find = finding(rm, { pipelineId: implants.id });
    rm['input'] = { id: foundBy(find) };
    const made = ok<{ id: string }>(await driver.call('workflows.create', { name: `Close lost plans ${key('w')}`, type: 'marketing', from: manual([find, rm]) }), 'the agent drafting the workflow');
    const first = await driver.call('workflows.publish', { id: made.id });
    if (!first.ok) {
      const approvalId = approvalOf(first);
      expect(approvalId, `the publish waits for a person: ${said(first)}`).toBeTruthy();
      ok(await rest(h, 'Acme Admin').call('approvals.decide', { id: approvalId, decision: 'approve' }), 'the Admin approving the publish');
      ok(await driver.call('workflows.publish', { id: made.id }, { approvalId: approvalId ?? '' }), 'the approved publish');
    }
    const runs: Enrollment[] = [];
    for (const c of people) runs.push(await through(made.id, c));
    const waiting = JSON.stringify(ok(await rest(h, 'Acme Admin').call('approvals.list', { status: 'waiting' }), 'listing the waiting approvals'));
    const left = [];
    for (const p of plans) left.push((await read(p.id)) === null ? 'removed' : 'live');
    expect(
      { runs: runs.map((e) => [e.status, entryOf(e, rm)?.outcome ?? 'waiting', e.waitingOn?.kind ?? null]), left, says: /removed 100 Records/.test(waiting) },
      runs.map(shown).join(' '),
    ).toEqual({
      runs: [
        ['finished', 'done', null],
        ['finished', 'done', null],
        ['active', 'waiting', 'approval'],
      ],
      left: ['removed', 'removed', 'live'],
      says: true,
    });
  }, 10 * 60_000);
});

async function kimWithoutPipelineSettings(): Promise<void> {
  const at = await h.tenant(OWNER, null);
  const all = [...ROLE_ACTIONS];
  const rights = { contacts: all, notes: all, workflows: all, opportunities: all.filter((a) => a !== 'manage-settings') };
  const made = await h.roles.create(at, { name: `Treatment coordinator ${key('r')}`, rights });
  must(typeof made.id === 'string', 'the Role has no id');
  await h.roles.assign(at, kimId, { roleId: made.id });
}

describe('a pipeline limited to other Users', () => {
  it("is not reachable by Kim's workflow: a move into it is refused at publish or skipped, her Find does not find Rosa's Opportunity in it, and her steps on it, enrolled by the Owner, change nothing", async () => {
    await kimWithoutPipelineSettings();
    const kim = rest(h, 'Kim');
    const vip = await pipeline('VIP implants');
    const open = await pipeline('Consultations', ['Booked', 'Seen']);
    ok(await owner().call('pipelines.visibility.set', { id: vip.id, userIds: [h.world.user('Sam').id] }), 'limiting VIP implants to Sam');
    const rosa = await person('Rosa', 'Delgado');
    const lena = await person('Lena', 'Okafor');
    const hidden = await deal(vip, rosa, 'Delgado full-arch implants');
    const seen = await deal(open, lena, 'Okafor consultation', 'Booked');
    const kimSees = await kim.call('opportunities.get', { id: hidden.id });
    const before = { hidden: await state(hidden.id), seen: await state(seen.id) };
    const into = moving(ENROLLED, vip.id, stage(vip, 'Treatment booked'));
    const intoWf = ok<{ id: string }>(await kim.call('workflows.create', { name: `Upgrade to VIP ${key('w')}`, type: 'marketing', from: manual([into]) }), 'Kim drafting the move');
    const intoPublish = await kim.call('workflows.publish', { id: intoWf.id });
    const intoRun = intoPublish.ok ? await through(intoWf.id, seen.id) : null;
    const tagged: Step = { id: key('tag'), kind: 'tags', action: 'add', tags: ['no-open-plan'] };
    const find = finding(null, { status: 'any' }, tagged);
    const findWf = ok<{ id: string }>(await kim.call('workflows.create', { name: `Find a plan ${key('w')}`, type: 'marketing', from: manual([find, tagged]) }), 'Kim drafting the Find');
    ok(await kim.call('workflows.publish', { id: findWf.id }), 'Kim publishing the Find');
    const found = await through(findWf.id, rosa);
    const onIt = [updating(ENROLLED, { name: 'Renamed by Kim' }), moving(ENROLLED, vip.id, stage(vip, 'Treatment done')), marking(ENROLLED, 'won'), removing(ENROLLED)];
    const onWf = ok<{ id: string }>(await kim.call('workflows.create', { name: `Close VIP plans ${key('w')}`, type: 'marketing', from: manual(onIt) }), 'Kim drafting the steps');
    ok(await kim.call('workflows.publish', { id: onWf.id }), 'Kim publishing the steps');
    const enrolled = await owner().call('workflows.enrol', { workflowId: onWf.id, recordIds: [hidden.id] });
    const onRunId = enrolled.ok ? (enrolled.data as { enrollments: { id: string }[] }).enrollments[0]?.id : undefined;
    const onRun = onRunId === undefined ? null : await settled(onRunId);
    expect(
      {
        kimSees: code(kimSees),
        into: ['run skipped', 'refused naming the step'].includes(intoPublish.ok ? `run ${intoRun === null ? '' : outcomes(intoRun, [into]).join()}` : `refused ${JSON.stringify(intoPublish.error).includes(into.id) ? 'naming the step' : 'elsewhere'}`),
        find: [entryOf(found, find)?.branch, entryOf(found, tagged)?.outcome],
        onIt: onRun === null ? `not enrolled: ${code(enrolled)}` : outcomes(onRun, onIt).includes('done') ? outcomes(onRun, onIt) : 'none done',
        after: { hidden: await state(hidden.id), seen: await state(seen.id) },
      },
      `${said(intoPublish)} ${intoRun ? shown(intoRun) : ''} ${shown(found)} ${onRun ? shown(onRun) : said(enrolled)}`,
    ).toEqual({
      kimSees: 'not_found',
      into: true,
      find: ['none', 'done'],
      onIt: 'none done',
      after: before,
    });
  }, SLOW);
});

type Win = { document: { documentElement: { classList: { contains(name: string): boolean }; scrollWidth: number } }; innerWidth: number };

const LOOKS = [
  { theme: 'light', size: 'desktop' },
  { theme: 'dark', size: 'desktop' },
  { theme: 'light', size: 'phone' },
  { theme: 'dark', size: 'phone' },
] as const;
const SIZES = { desktop: { width: 1440, height: 960 }, phone: { width: 390, height: 844 } } as const;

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
  const dir = join(logs, newest, 'opportunity-update');
  mkdirSync(dir, { recursive: true });
  return dir;
}

async function opened(as: string, look: (typeof LOOKS)[number], workflowId: string): Promise<BrowserPage> {
  const browser = await h.browser();
  const page = await browser.page({ as, subAccount: 'Acme' });
  await page.setViewportSize(SIZES[look.size]);
  await page.addInitScript({ content: `localStorage.setItem('madops.preferences', JSON.stringify({ theme: '${look.theme}' }))` });
  await page.goto(browser.path('Acme', `automation/workflows/${workflowId}`));
  await page.getByTestId('workflow-editor').waitFor({ state: 'visible', timeout: WAIT });
  return page;
}

const fits = (page: BrowserPage) => page.evaluate(() => (globalThis as unknown as Win).document.documentElement.scrollWidth <= (globalThis as unknown as Win).innerWidth);

async function panelOf(page: BrowserPage, step: Step) {
  const open = page.getByTestId('step-panel');
  if (await open.isVisible().catch(() => false)) await open.getByRole('button', { name: 'Close', exact: true }).click({ timeout: WAIT });
  await page.getByTestId(`step-${step.id}`).click({ timeout: WAIT });
  const panel = page.getByTestId('step-panel');
  await panel.waitFor({ state: 'visible', timeout: WAIT });
  return panel;
}

async function offered(page: BrowserPage, box: ReturnType<BrowserPage['getByRole']>): Promise<string[]> {
  await box.click({ timeout: WAIT });
  await page.getByRole('option').first().waitFor({ state: 'visible', timeout: WAIT });
  const words = (await page.getByRole('option').allInnerTexts()).map((t) => t.trim());
  await page.keyboard.press('Escape');
  return words;
}

async function chooseIn(page: BrowserPage, box: ReturnType<BrowserPage['getByRole']>, option: string): Promise<void> {
  await box.click({ timeout: WAIT });
  await page.getByRole('option', { name: option, exact: true }).click({ timeout: WAIT });
}

async function savedInput(workflowId: string, step: Step, done: (input: Record<string, unknown>) => boolean): Promise<Record<string, unknown>> {
  let input: Record<string, unknown> = {};
  for (let i = 0; i < 60; i++) {
    const wf = ok<{ draft: { steps: Step[] } }>(await owner().call('workflows.get', { id: workflowId }), 'reading the draft');
    input = (wf.draft.steps.find((s) => s.id === step.id)?.['input'] ?? {}) as Record<string, unknown>;
    if (done(input)) break;
    await pause(250);
  }
  return input;
}

describe('the Add action panel and the four panels', () => {
  it('preserves an existing lost reason while the first request is pending, then offers the configured choices', async () => {
    const kept = marking(ENROLLED, 'lost', 'Price');
    const removed = marking(ENROLLED, 'lost', GONE_REASON);
    const workflow = await draft(h, manual([kept, removed]), owner(), 'Lost reason on a slow connection');
    const page = await opened('Sam', LOOKS[0], workflow.id);
    const requested = Promise.withResolvers<void>();
    const release = Promise.withResolvers<void>();
    try {
      await page.route((url) => url.pathname === '/api/opportunities/lost-reasons/list', async (route) => {
        requested.resolve();
        await release.promise;
        await route.continue();
      });
      const panel = await panelOf(page, kept);
      await requested.promise;
      const reason = panel.getByLabel('Lost reason', { exact: true });
      expect(await reason.isDisabled(), 'choices must wait for their first reply').toBe(true);
      expect(await reason.inputValue(), 'the current reason stays readable').toBe('Price');
      expect(await panel.getByText('One that no longer exists', { exact: true }).count()).toBe(0);
      release.resolve();

      const choices = panel.getByRole('combobox', { name: 'Lost reason', exact: true });
      await choices.waitFor({ timeout: WAIT });
      expect(await choices.innerText()).toBe('Price');
      expect(await offered(page, choices)).toEqual(['No reason', ...REASONS]);
      await chooseIn(page, choices, 'No reply');
      expect((await savedInput(workflow.id, kept, (input) => input['lostReason'] === 'No reply'))['lostReason']).toBe('No reply');
      const other = await panelOf(page, removed);
      expect(await other.getByRole('combobox', { name: 'Lost reason', exact: true }).innerText()).toBe('One that no longer exists');
    } finally {
      release.resolve();
      await page.context().close();
    }
  }, SLOW);


  for (const look of LOOKS) {
    it(`the Add action panel lists the four under Opportunity; each panel says what it does, picks the enrolled or the found Opportunity by name, and saves what is typed and chosen; the cards say what each does; a reason deleted since reads as gone; the page fits the screen (${look.theme}, ${look.size})`, async () => {
      const implants = await pipeline('Implants');
      const cosmetic = await pipeline('Cosmetic', ['Shade match', 'Whitening booked']);
      const upd = updating('', {});
      const find = finding(upd, { pipelineId: implants.id });
      upd['input'] = { id: foundBy(find) };
      const mv = { ...moving(ENROLLED, ''), input: { id: '', pipelineId: '' } };
      const st = marking('', 'won');
      const gone = marking(foundBy(find), 'lost', GONE_REASON);
      const rm = removing(foundBy(find));
      const wf = await draft(h, manual([find, upd, mv, st, gone, rm]), owner(), `Implant plan follow-up ${look.theme} ${look.size} ${key('w')}`);
      const dir = shotDir();
      const name = `${look.theme}-${look.size}`;
      const seen: Record<string, unknown> = {};
      let page: BrowserPage | undefined;
      try {
        page = await opened('Sam', look, wf.id);
        seen['dark'] = await page.evaluate(() => (globalThis as unknown as Win).document.documentElement.classList.contains('dark'));
        await page.getByTestId('add-step-end').first().click({ timeout: WAIT });
        await page.getByTestId('add-step-search').fill('opportunity');
        const entries: Record<string, { text: string; group: string | null }> = {};
        for (const id of ['update-opportunity', 'move-opportunity', 'opportunity-status', 'remove-found-opportunity']) {
          const entry = page.getByTestId(`add-step-${id}`);
          await entry.waitFor({ state: 'visible', timeout: 10_000 });
          entries[id] = { text: (await entry.innerText()).trim(), group: await entry.locator('xpath=ancestor::*[@role="listbox"][1]').getAttribute('aria-label') };
        }
        seen['entries'] = entries;
        seen['pickerFits'] = await fits(page);
        await page.screenshot({ path: join(dir, `${name}-picker.png`) });
        await page.keyboard.press('Escape');
        let panel = await panelOf(page, upd);
        const text = async () => (await panel.innerText()).replace(/\s+/g, ' ');
        seen['updateAbout'] = (await text()).includes('Changes the name, value or source of the opportunity this workflow runs for, or of one a Find opportunity step found.');
        const which = panel.getByRole('combobox', { name: 'Opportunity', exact: true });
        seen['which'] = { shows: (await which.innerText()).trim(), offered: await offered(page, which) };
        await panel.getByLabel('Opportunity name', { exact: true }).fill('{{contact.last_name}} implant plan – signed');
        await panel.getByLabel('Value', { exact: true }).fill('7342.19');
        await panel.getByLabel('Source', { exact: true }).fill('Spring open day');
        await panel.getByLabel('Opportunity name', { exact: true }).click();
        seen['update'] = await savedInput(wf.id, upd, (i) => i['source'] === 'Spring open day' && i['value'] !== undefined && i['name'] !== undefined);
        seen['updateFits'] = await fits(page);
        await page.screenshot({ path: join(dir, `${name}-update.png`) });
        panel = await panelOf(page, mv);
        seen['moveAbout'] = (await text()).includes('Moves the opportunity this workflow runs for, or one a Find opportunity step found, to a stage of its pipeline or of another.');
        await chooseIn(page, panel.getByRole('combobox', { name: 'Opportunity', exact: true }), 'The opportunity this workflow runs for');
        const pipelines = await offered(page, panel.getByRole('combobox', { name: 'Pipeline', exact: true }));
        seen['pipelines'] = [implants.name, cosmetic.name].map((n) => pipelines.includes(n));
        await chooseIn(page, panel.getByRole('combobox', { name: 'Pipeline', exact: true }), cosmetic.name);
        const stageBox = panel.getByRole('combobox', { name: 'Stage', exact: true });
        await stageBox.waitFor({ state: 'visible', timeout: WAIT });
        seen['stages'] = await offered(page, stageBox);
        await chooseIn(page, stageBox, 'Whitening booked');
        seen['move'] = await savedInput(wf.id, mv, (i) => i['stageId'] === stage(cosmetic, 'Whitening booked'));
        await page.screenshot({ path: join(dir, `${name}-move.png`) });
        panel = await panelOf(page, st);
        seen['statusAbout'] = (await text()).includes('Marks the opportunity this workflow runs for, or one a Find opportunity step found, open, won, lost or abandoned.');
        await chooseIn(page, panel.getByRole('combobox', { name: 'Opportunity', exact: true }), 'Found by Find implant plan');
        const statusBox = panel.getByRole('combobox', { name: 'Status', exact: true });
        seen['statuses'] = await offered(page, statusBox);
        await chooseIn(page, statusBox, 'Lost');
        const reasonBox = panel.getByRole('combobox', { name: 'Lost reason', exact: true });
        await reasonBox.waitFor({ state: 'visible', timeout: WAIT });
        seen['reasons'] = await offered(page, reasonBox);
        await chooseIn(page, reasonBox, 'Price');
        seen['status'] = await savedInput(wf.id, st, (i) => i['lostReason'] === 'Price');
        await page.screenshot({ path: join(dir, `${name}-status.png`) });
        panel = await panelOf(page, gone);
        seen['gone'] = (await panel.getByRole('combobox', { name: 'Lost reason', exact: true }).innerText()).trim();
        await page.screenshot({ path: join(dir, `${name}-gone-reason.png`) });
        panel = await panelOf(page, rm);
        seen['removeHint'] = (await text()).includes('The opportunity goes to the trash, where it can be restored for 30 days.');
        seen['removeFits'] = await fits(page);
        await page.screenshot({ path: join(dir, `${name}-remove.png`) });
        await panel.getByRole('button', { name: 'Close', exact: true }).click({ timeout: WAIT });
        const card = async (s: Step) => (await page?.getByTestId(`step-${s.id}`).innerText())?.replace(/\s+/g, ' ') ?? '';
        seen['cards'] = { update: (await card(upd)).includes('Delgado implant plan – signed') || (await card(upd)).includes('{{contact.last_name}} implant plan – signed'), move: (await card(mv)).includes('Moves the opportunity'), status: (await card(st)).includes('Lost'), remove: (await card(rm)).includes('Removes the opportunity') };
        seen['canvasFits'] = await fits(page);
        await page.screenshot({ path: join(dir, `${name}-canvas.png`) });
      } finally {
        await page?.context().close().catch(() => undefined);
      }
      expect(seen).toEqual({
        dark: look.theme === 'dark',
        entries: {
          'update-opportunity': { text: 'Update opportunity', group: 'Opportunity' },
          'move-opportunity': { text: 'Move opportunity to a stage', group: 'Opportunity' },
          'opportunity-status': { text: 'Change opportunity status', group: 'Opportunity' },
          'remove-found-opportunity': { text: 'Remove this opportunity', group: 'Opportunity' },
        },
        pickerFits: true,
        updateAbout: true,
        which: { shows: 'Found by Find implant plan', offered: ['The opportunity this workflow runs for', 'Found by Find implant plan'] },
        update: { id: foundBy(find), name: '{{contact.last_name}} implant plan – signed', value: { amountMicros: 7_342_190_000 }, source: 'Spring open day' },
        updateFits: true,
        moveAbout: true,
        pipelines: [true, true],
        stages: ['The first stage', 'Shade match', 'Whitening booked'],
        move: { id: ENROLLED, pipelineId: cosmetic.id, stageId: stage(cosmetic, 'Whitening booked') },
        statusAbout: true,
        statuses: ['Open', 'Won', 'Lost', 'Abandoned'],
        reasons: ['No reason', ...REASONS],
        status: { id: foundBy(find), status: 'lost', lostReason: 'Price' },
        gone: 'One that no longer exists',
        removeHint: true,
        removeFits: true,
        cards: { update: true, move: true, status: true, remove: true },
        canvasFits: true,
      });
    }, 2 * SLOW);
  }

  for (const look of [LOOKS[0], LOOKS[3]] as const) {
    it(`Kim's Move panel offers the pipelines she sees and not one limited to Sam (${look.theme}, ${look.size})`, async () => {
      await kimWithoutPipelineSettings();
      const vip = await pipeline('VIP implants');
      const open = await pipeline('Consultations', ['Booked', 'Seen']);
      ok(await owner().call('pipelines.visibility.set', { id: vip.id, userIds: [h.world.user('Sam').id] }), 'limiting VIP implants to Sam');
      const mv = { ...moving(ENROLLED, ''), input: { id: ENROLLED, pipelineId: '' } };
      const wf = ok<{ id: string }>(await rest(h, 'Kim').call('workflows.create', { name: `Move a plan ${key('w')}`, type: 'marketing', from: manual([mv]) }), 'Kim drafting');
      let page: BrowserPage | undefined;
      const got = { pipelines: [] as string[] };
      try {
        page = await opened('Kim', look, wf.id);
        const panel = await panelOf(page, mv);
        got.pipelines = await offered(page, panel.getByRole('combobox', { name: 'Pipeline', exact: true }));
        await page.screenshot({ path: join(shotDir(), `kim-${look.theme}-${look.size}-pipelines.png`) });
      } finally {
        await page?.context().close().catch(() => undefined);
      }
      expect({ open: got.pipelines.includes(open.name), vip: got.pipelines.includes(vip.name) }, JSON.stringify(got.pipelines)).toEqual({ open: true, vip: false });
    }, SLOW);
  }
});
