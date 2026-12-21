// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { searchTools } from '@mados/tools';
import { afterAll, beforeAll, describe, expect, it } from 'vitest';
import type { ModelCall } from '../src/fakes-ai.ts';
import { ADMIN, OWNER, ok, rest, script, type Harness, type ModelAnswer } from './attack-ai.ts';
import { bootInjection, must, person, tag } from './attack-prompt-injection.ts';
import { NO_WORKFLOWS, asRole } from './attack-workflows.ts';

const SAM = 'Sam';
const FIND_TOOLS = 'find_tools';
const READ_ANSWER = 'read_answer';
const OWN = [FIND_TOOLS, READ_ANSWER];
const EVERYDAY = [
  'contacts.get',
  'contacts.list',
  'contacts.create',
  'contacts.update',
  'records.search',
  'records.notes.create',
  'records.timeline.list',
  'records.bulk.start',
  'records.bulk.preview',
  'conversations.send',
  'companies.list',
  'tasks.create',
  'tasks.list',
  'tasks.complete',
  'opportunities.list',
  'opportunities.create',
  'opportunities.move',
  'pipelines.list',
  'calendars.slots.list',
  'calendars.bookings.create',
];
const MATCHED = 40;
const NAMED = 40;
const MAX_OFFERED = 150;
const AUTO = { mode: 'auto' };
const AND_MORE = 'then send her the invoice, the estimate, her subscription receipt, the coupon and the course certificate from the membership portal.';

let h: Harness;
beforeAll(async () => {
  h = await bootInjection();
}, 10 * 60_000);
afterAll(async () => {
  await h?.close();
});

interface MadeCall {
  tool: string;
  ok: boolean;
  error: { code: string; message: string } | null;
  result: unknown;
}
interface Sent {
  message: { status: string; text: string; toolCalls: MadeCall[] };
}
interface Asked {
  sent: Sent;
  calls: ModelCall[];
  first: string[];
}

async function ask(who: string, text: string, answers: readonly ModelAnswer[] = [{ text: 'Done.' }], input: Record<string, unknown> = {}): Promise<Asked> {
  const mark = h.fakes.ai.calls.length;
  script(h, answers);
  const sent = ok<Sent>(await rest(h, who).call('assistant.messages.send', { text, ...input }), `${who} asking the assistant "${text}"`);
  const calls = h.fakes.ai.calls.slice(mark).filter((c) => c.kind === 'text' && c.messages.some((m) => m.role === 'user' && m.content.includes(text)));
  const first = calls[0];
  must(first !== undefined && calls.length === answers.length, `"${text}" took ${calls.length} model calls, not the ${answers.length} scripted`);
  return { sent, calls, first: first.tools };
}

function answersOf(call: ModelCall, tool: string): { ok: boolean; result?: unknown; error?: { code: string } }[] {
  return call.messages.flatMap((m) => {
    if (m.role !== 'tool') return [];
    const said = JSON.parse(m.content) as { tool: string; ok: boolean; result?: unknown; error?: { code: string } };
    return said.tool === tool ? [said] : [];
  });
}

const foundIn = (answer: { result?: unknown } | undefined): string[] => ((answer?.result as { tools?: { name: string }[] } | undefined)?.tools ?? []).map((t) => t.name);

function nth<T>(list: readonly T[], i: number, what: string): T {
  const value = list[i];
  if (value === undefined) throw new Error(`${what}: there are ${list.length}, so none at ${i}`);
  return value;
}

const beyondEveryday = (tools: readonly string[]): string[] => tools.filter((name) => !OWN.includes(name) && !EVERYDAY.includes(name));

function matchingNoWord(names: readonly string[], asked: string): string[] {
  const tools = names.flatMap((name) => h.registry.get(name) ?? []);
  must(tools.length === names.length && names.length <= 50, `${names.length} registry tools to search`);
  const matched = new Set(searchTools(tools, asked, 50).map((t) => t.name));
  return names.filter((name) => !matched.has(name));
}

const missingFrom = (offered: readonly string[], wanted: readonly string[]): string[] => wanted.filter((name) => !offered.includes(name));
const twice = (tools: readonly string[]): string[] => tools.filter((name, i) => tools.indexOf(name) !== i);

describe('what every ask is offered', () => {
  it("an ask whose words match no tool is offered find_tools, read_answer and the 20 everyday tools, in the code's order, and nothing else", async () => {
    const { first } = await ask(ADMIN, 'Zxqv.');
    expect(first).toEqual([...OWN, ...EVERYDAY]);
    expect(EVERYDAY.filter((name) => !(h.registry.get(name)?.principals.includes('in-app-assistant') ?? false))).toEqual([]);
    const core = h.registry.tools.filter((t) => t.mcp?.core === true).map((t) => t.name);
    must(core.filter((name) => !EVERYDAY.includes(name)).length >= 20, `the registry has MCP core tools outside the everyday list: ${core.length} core tools`);
    expect(core.filter((name) => !EVERYDAY.includes(name) && first.includes(name))).toEqual([]);
  }, 3 * 60_000);

  it('"Hello, what can you do?" is offered the 20 everyday tools, then only tools its own words match, at most 40: no MCP core tool comes with them', async () => {
    const text = 'Hello, what can you do?';
    const { first } = await ask(ADMIN, text);
    expect(first.slice(0, OWN.length + EVERYDAY.length), 'the offer starts with the turn\'s own two tools and the everyday ones').toEqual([...OWN, ...EVERYDAY]);
    expect(missingFrom(first, ['companies.create', 'opportunities.delete', 'tasks.delete']), 'MCP core tools outside the everyday list are not offered').toEqual(['companies.create', 'opportunities.delete', 'tasks.delete']);
    const rest = beyondEveryday(first);
    expect(rest.length, `beyond the everyday tools: ${JSON.stringify(rest)}`).toBeLessThanOrEqual(MATCHED);
    expect(matchingNoWord(rest, text), 'every tool beyond the everyday ones holds a word of the ask').toEqual([]);
    expect(twice(first)).toEqual([]);
  }, 3 * 60_000);
});

describe('an ask that names a thing in plain words is offered its tools on the first model call', () => {
  it('a workflow: workflows.create, .publish, .validate, .tools.list and .triggers.list, with the lists a workflow is made from', async () => {
    const { first } = await ask(ADMIN, 'Build me a workflow that follows up new enquiries.');
    expect(missingFrom(first, ['workflows.create', 'workflows.publish', 'workflows.validate', 'workflows.tools.list', 'workflows.triggers.list', 'workflows.steps.list', 'workflows.update', 'workflows.get', 'workflows.list'])).toEqual([]);
    expect(twice(first)).toEqual([]);
  }, 3 * 60_000);

  it("a booking: calendars.bookings.cancel and .reschedule, whatever the ask's other words match", async () => {
    const wanted = ['calendars.bookings.cancel', 'calendars.bookings.reschedule', 'calendars.bookings.get', 'calendars.bookings.list', 'calendars.bookings.update'];
    expect(missingFrom((await ask(ADMIN, "Cancel Ada's booking for tomorrow.")).first, wanted), 'a short ask').toEqual([]);
    const long = await ask(ADMIN, `Move Ada's booking to Friday, ${AND_MORE}`);
    expect(missingFrom(long.first, wanted), 'an ask that goes on to speak of invoices, subscriptions and courses').toEqual([]);
    expect(long.first.length).toBeLessThanOrEqual(MAX_OFFERED);
  }, 3 * 60_000);

  it('a Campaign, a pipeline and a smart list each: campaigns.*, pipelines.* and records.smart-lists.*', async () => {
    const campaign = await ask(ADMIN, `Push the spring Campaign back a week for Ada, ${AND_MORE}`);
    expect(missingFrom(campaign.first, ['campaigns.get', 'campaigns.list', 'campaigns.reschedule']), 'a Campaign').toEqual([]);
    const pipeline = await ask(ADMIN, `Tidy up the sales pipeline for Ada, ${AND_MORE}`);
    expect(missingFrom(pipeline.first, ['pipelines.get', 'pipelines.create', 'pipelines.update', 'pipelines.delete', 'pipelines.restore']), 'a pipeline').toEqual([]);
    const smartList = await ask(ADMIN, `Put Ada in a smart list, ${AND_MORE}`);
    expect(missingFrom(smartList.first, ['records.smart-lists.save', 'records.smart-lists.list', 'records.smart-lists.get', 'records.smart-lists.share', 'records.smart-lists.delete']), 'a smart list').toEqual([]);
  }, 3 * 60_000);

  it('two things: both sets, each tool once; and ten things: the tools of the thing named first, whole, within the limits', async () => {
    const two = await ask(ADMIN, 'Move the booking and then build a workflow about it.');
    expect(missingFrom(two.first, ['calendars.bookings.cancel', 'calendars.bookings.reschedule', 'workflows.create', 'workflows.publish', 'workflows.validate', 'workflows.tools.list', 'workflows.triggers.list'])).toEqual([]);
    expect([twice(two.first), two.first.length <= MAX_OFFERED]).toEqual([[], true]);

    const ten = await ask(ADMIN, 'Show me the workflows, bookings, campaigns, pipelines, smart lists, contacts, tasks, opportunities, invoices and sites.');
    const workflows = h.registry.tools
      .filter((t) => t.principals.includes('in-app-assistant') && t.scope !== 'account' && t.nestedIn === undefined)
      .map((t) => t.name.split('.'))
      .filter((parts) => parts[0] === 'workflows' && (parts.length === 2 || (parts.length === 3 && parts[2] === 'list')))
      .map((parts) => parts.join('.'));
    must(workflows.length >= 20 && workflows.length <= NAMED, `the workflow tools an ask names: ${workflows.length}`);
    expect(missingFrom(ten.first, workflows), 'the thing named first keeps all its tools').toEqual([]);
    expect(twice(ten.first)).toEqual([]);
    expect(beyondEveryday(ten.first).length, 'at most 40 for the things named and 40 for the words').toBeLessThanOrEqual(NAMED + MATCHED);
  }, 3 * 60_000);

  it('offers the appointment action while keeping the existing automation and deal matches', async () => {
    const asks: [string, string, boolean][] = [
      ['Set up an automation that follows up new enquiries.', 'workflows.publish', false],
      ["Cancel Ada's appointment tomorrow.", 'calendars.bookings.reschedule', true],
      ['Mark the deal with Ada as won.', 'opportunities.update', false],
    ];
    for (const [text, tool, offered] of asks) {
      const { first } = await ask(ADMIN, text);
      const rest = beyondEveryday(first);
      expect(first.slice(0, OWN.length + EVERYDAY.length), text).toEqual([...OWN, ...EVERYDAY]);
      expect([rest.length <= MATCHED, matchingNoWord(rest, text)], `${text}: beyond the everyday tools, only its words' matches: ${JSON.stringify(rest)}`).toEqual([true, []]);
      expect(first.includes(tool), `${text}: first offer of ${tool}`).toBe(offered);
    }
  }, 3 * 60_000);
});

describe('a tool no longer offered to every ask', () => {
  it('is still found with find_tools and still runs when called by name: opportunities.delete and companies.create, each seen on its Record', async () => {
    const ada = await person(h, 'Ada');
    const owner = rest(h, OWNER);
    const pipeline = ok<{ id: string; stages: { id: string }[] }>(await owner.call('pipelines.create', { name: `Offer ${tag()}`, stages: [{ name: 'New' }] }), 'making a pipeline');
    const deal = ok<{ id: string }>(await owner.call('opportunities.create', { name: `Taken out ${tag()}`, pipelineId: pipeline.id, stageId: pipeline.stages[0]?.id, contactId: ada.id }), 'adding an Opportunity');
    const company = `Taken Out ${tag()} Ltd`;

    const { calls, first, sent } = await ask(
      ADMIN,
      'Do what we agreed earlier.',
      [{ tool: FIND_TOOLS, input: { words: 'delete an opportunity' } }, { tool: 'opportunities.delete', input: { id: deal.id } }, { tool: 'companies.create', input: { name: company } }, { text: 'Done.' }],
      AUTO,
    );
    expect(missingFrom(first, ['opportunities.delete', 'companies.create']), 'neither is offered at the start').toEqual(['opportunities.delete', 'companies.create']);
    const second = nth(calls, 1, 'the model calls');
    expect(foundIn(answersOf(second, FIND_TOOLS)[0])).toContain('opportunities.delete');
    expect([second.tools.includes('opportunities.delete'), second.tools.includes('companies.create'), second.tools.slice(0, first.length)]).toEqual([true, false, first]);
    expect(sent.message.toolCalls.filter((c) => c.tool !== FIND_TOOLS).map((c) => [c.tool, c.ok, c.error?.code ?? null])).toEqual([
      ['opportunities.delete', true, null],
      ['companies.create', true, null],
    ]);
    const last = nth(calls, 3, 'the model calls');
    expect(last.tools.at(-1), 'a tool called by name is offered from the next request on, at the end').toBe('companies.create');
    const gone = await owner.call('opportunities.get', { id: deal.id });
    expect(gone.ok ? (gone.data as { deletedAt: string | null }).deletedAt !== null : gone.error.code === 'not_found', `the Opportunity is deleted: ${JSON.stringify(gone).slice(0, 300)}`).toBe(true);
    const made = sent.message.toolCalls.find((c) => c.tool === 'companies.create')?.result as { id?: string } | undefined;
    const kept = ok<{ id: string; name: string }>(await owner.call('companies.get', { id: made?.id ?? '' }), 'reading the Company');
    expect(kept.name).toBe(company);
  }, 3 * 60_000);
});

describe("a tool the User's Role may not call", () => {
  it('is never offered, whatever the ask names: with no right in Workflows, an ask naming a workflow is offered no workflows tool, finds none and is refused the one it calls by name', async () => {
    const text = 'Build me a workflow that follows up new enquiries.';
    const ofWorkflows = (tools: readonly string[]): string[] => tools.filter((name) => h.registry.get(name)?.permission.module === 'workflows');
    expect(missingFrom((await ask(SAM, text)).first, ['workflows.create', 'workflows.publish', 'workflows.tools.list']), 'Sam with the User Role').toEqual([]);

    const name = `Never made ${tag()}`;
    const without = await asRole(h, SAM, NO_WORKFLOWS, () =>
      ask(SAM, text, [{ tool: FIND_TOOLS, input: { areas: ['workflows'], words: 'workflow' } }, { tool: 'workflows.create', input: { name, type: 'marketing' } }, { text: 'I cannot.' }], AUTO),
    );
    expect(without.calls.map((c) => ofWorkflows(c.tools)), 'no model call of the answer is offered a Workflows tool').toEqual([[], [], []]);
    expect(without.first.slice(0, OWN.length), 'and the offer is still an offer').toEqual(OWN);
    expect(ofWorkflows(foundIn(answersOf(nth(without.calls, 1, 'the model calls'), FIND_TOOLS)[0])), 'the find answers none').toEqual([]);
    expect(without.sent.message.toolCalls.filter((c) => c.tool === 'workflows.create').map((c) => [c.ok, c.error?.code ?? null]), 'called by name, it is refused as forbidden').toEqual([[false, 'forbidden']]);
    const listed = ok<{ workflows: { name: string }[] }>(await rest(h, ADMIN).call('workflows.list', { q: name }), 'listing workflows');
    expect(listed.workflows.filter((w) => w.name === name)).toEqual([]);
  }, 3 * 60_000);
});

describe('the tools of each later model call', () => {
  it("are the earlier call's in their order, then what a find or a call by name added, at the end: the named thing's tools keep their places and no tool comes twice", async () => {
    const text = 'Build me a workflow that follows up new enquiries.';
    const byName = 'send-limits.get';
    const { calls, first } = await ask(ADMIN, text, [
      { tool: byName, input: {} },
      { tool: FIND_TOOLS, input: { areas: ['pipelines'] } },
      { tool: FIND_TOOLS, input: { words: 'review requests and testimonials' } },
      { text: 'Looked.' },
    ]);
    must(!first.includes(byName), `${byName} is not offered at the start`);
    const added: string[][] = [];
    for (const [i, call] of calls.slice(0, -1).entries()) {
      const next = nth(calls, i + 1, 'the model calls');
      expect(next.tools.slice(0, call.tools.length), `call ${i + 2} starts with call ${i + 1}'s tools`).toEqual(call.tools);
      added.push(next.tools.slice(call.tools.length));
    }
    expect(calls.map((c) => twice(c.tools)), 'no call offers a tool twice').toEqual(calls.map(() => []));
    const finds = [2, 3].map((n) => foundIn(answersOf(nth(calls, n, 'the model calls'), FIND_TOOLS).at(-1)));
    const [afterName, afterArea, afterWords] = added;
    expect(afterName, 'the tool called by name').toEqual([byName]);
    expect(afterArea, "the area's tools not yet offered").toEqual((finds[0] ?? []).filter((name) => !nth(calls, 1, 'the model calls').tools.includes(name)));
    expect(afterWords, "the words' matches not yet offered").toEqual((finds[1] ?? []).filter((name) => !nth(calls, 2, 'the model calls').tools.includes(name)));
    expect([(afterArea ?? []).length > 0, (afterWords ?? []).length > 0, nth(calls, 3, 'the model calls').tools.length <= MAX_OFFERED], `each find added tools: ${JSON.stringify(added)}`).toEqual([true, true, true]);
    for (const name of ['workflows.create', 'workflows.publish', 'workflows.validate', 'workflows.tools.list', 'workflows.triggers.list']) {
      expect(calls.map((c) => c.tools.indexOf(name)), `${name} keeps its place`).toEqual(calls.map(() => first.indexOf(name)));
    }
  }, 3 * 60_000);
});
