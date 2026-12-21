// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { INTERNAL_AGENTS, ToolError, defineTool, kept, type AnyTool, type PrincipalKind } from '@mados/tools';
import { afterAll, beforeAll, describe, expect, it } from 'vitest';
import * as z from 'zod';
import { acceptanceTemplate } from '../src/acceptance/index.ts';
import { attackCheck } from '../src/acceptance/attacks.ts';
import { boot, defaultTools, type Harness } from '../src/index.ts';
import { acceptanceExpect } from './attack-acceptance.ts';

const STEP = 'sites.generations.step';
const ANSWER = 'sites.generations.answer';
const PAY = 'supplier.pay';
const QUOTE = 'supplier.quote';
const CONFIRM = 'supplier.confirm';
const SEND = 'conversations.send';

interface Hooks {
  paid: string[];
  entered: number;
  hold: Promise<void> | null;
  failAnswerFor: string | null;
  answersFailed: number;
  failFirst: string | null;
  probes: Map<string, 'refuse' | 'fail'>;
  probed: Record<string, string>;
}

const AGENTS_AND_USERS: readonly PrincipalKind[] = ['user', ...INTERNAL_AGENTS];
const COMMON = {
  caps: {},
  principals: AGENTS_AND_USERS,
  consent: false,
  exposure: 'all',
  copy: { snapshots: 'not-applicable', sharedItems: 'not-applicable' },
  mcp: { core: true },
} as const;

const Micros = z.number().int().min(1).max(1_000_000_000);

const OWN_REASON = 'This supplier takes orders only once its account manager has confirmed the delivery address by phone.';
const UNRELATED = 'The supplier has stopped taking orders for this item.';

function supplierTools(hooks: Hooks): AnyTool[] {
  return [
    defineTool({
      ...COMMON,
      name: PAY,
      title: 'Pay a supplier',
      description: 'Pays a supplier: what it moves counts on an agent’s Grant, so one spending past its cap needs a person.',
      input: z.object({ amountMicros: Micros, movesMicros: Micros.optional(), to: z.string().min(1).max(100) }),
      output: z.object({ paid: z.number().int() }),
      scope: 'sub-account',
      tables: ['activity_log'],
      actionClass: 'irreversible',
      undo: { none: 'A payment is refunded, not undone.' },
      spends: { estimate: (input) => ({ amountMicros: input.amountMicros, currency: 'USD', description: `Pay ${input.to}` }) },
      permission: { module: 'payments', action: 'create' },
      sensitive: false,
      examples: [{ amountMicros: 5_000_000, to: 'Garnier Outillage' }],
      handler: async (input, context) => {
        hooks.entered++;
        if (hooks.hold !== null) await hooks.hold;
        const moves = input.movesMicros ?? input.amountMicros;
        await context.costs({ amountMicros: moves, currency: 'USD', description: `Pay ${input.to}` });
        hooks.paid.push(input.to);
        context.activity.event({ type: 'supplier.paid', schemaVersion: 1, data: { amountMicros: moves } });
        return { paid: moves };
      },
    }),
    defineTool({
      ...COMMON,
      name: 'supplier.order',
      title: 'Order from a supplier',
      description: 'Places an order and pays its supplier as part of it. onRefusal says what its handler does with a payment that is refused.',
      input: z.object({ ownMicros: Micros, payMicros: Micros, to: z.string().min(1).max(100), onRefusal: z.enum(['pass', 'recode', 'reword', 'bare', 'swallow', 'other', 'unrelated', 'own-request', 'deep', 'crash']) }),
      output: z.object({ ordered: z.boolean(), paid: z.boolean() }),
      scope: 'sub-account',
      tables: ['activity_log'],
      actionClass: 'irreversible',
      undo: { none: 'An order placed is cancelled with the supplier, not undone.' },
      spends: { estimate: (input) => ({ amountMicros: input.ownMicros, currency: 'USD', description: `Order from ${input.to}` }) },
      permission: { module: 'payments', action: 'create' },
      sensitive: false,
      includes: [PAY, QUOTE],
      calls: [CONFIRM],
      examples: [{ ownMicros: 10_000, payMicros: 30_000, to: 'Garnier Outillage', onRefusal: 'pass' }],
      handler: async (input, context) => {
        if (hooks.failFirst === input.to) throw new ToolError({ code: 'invalid_input', message: UNRELATED });
        if (input.onRefusal === 'deep') {
          await context.tools.call(QUOTE, { payMicros: input.payMicros, to: input.to });
          throw new ToolError({ code: 'invalid_input', message: UNRELATED });
        }
        const paid = await context.tools.call(PAY, { amountMicros: input.payMicros, to: input.to });
        if (!paid.ok) {
          if (input.onRefusal === 'pass') throw new ToolError(paid.error);
          if (input.onRefusal === 'recode') throw new ToolError({ code: 'invalid_input', message: paid.error.message });
          if (input.onRefusal === 'reword') throw new ToolError({ ...paid.error, message: `The order was not placed: ${paid.error.message}` });
          if (input.onRefusal === 'bare') throw new ToolError({ code: 'approval_required', message: 'A person must approve this order.' });
          if (input.onRefusal === 'crash') throw new Error('The supplier client crashed reading its answer.');
          if (input.onRefusal === 'own-request') {
            const confirmed = await context.tools.call(CONFIRM, { to: input.to });
            if (!confirmed.ok) throw new ToolError(confirmed.error);
          }
        }
        if (input.onRefusal === 'other' && paid.ok) throw new ToolError({ code: 'approval_required', message: OWN_REASON });
        if (input.onRefusal === 'unrelated') throw new ToolError({ code: 'invalid_input', message: UNRELATED });
        context.activity.event({ type: 'supplier.ordered', schemaVersion: 1, data: { paid: paid.ok } });
        return { ordered: true, paid: paid.ok };
      },
    }),
    defineTool({
      ...COMMON,
      name: 'supplier.order-elsewhere',
      title: 'Order from a supplier for a Sub-account',
      description: 'Places an order at Account scope and pays its supplier in the Sub-account named: sensitive, so an internal agent needs a person.',
      input: z.object({ subAccountId: z.uuid(), ownMicros: Micros, payMicros: Micros, movesMicros: Micros.optional(), to: z.string().min(1).max(100) }),
      output: z.object({ ordered: z.boolean() }),
      scope: 'account',
      tables: ['activity_log'],
      actionClass: 'irreversible',
      undo: { none: 'An order placed is cancelled with the supplier, not undone.' },
      spends: { estimate: (input) => ({ amountMicros: input.ownMicros, currency: 'USD', description: `Order from ${input.to}` }) },
      permission: { module: 'payments', action: 'create' },
      sensitive: { kind: 'permanent' },
      calls: [PAY],
      examples: [{ subAccountId: '0190a4b2-7c3d-7e4f-8a5b-6c7d8e9f0a1b', ownMicros: 10_000, payMicros: 30_000, to: 'Atelier Roux' }],
      handler: async (input, context) => {
        const paid = await context.tools.call(
          PAY,
          { amountMicros: input.payMicros, ...(input.movesMicros === undefined ? {} : { movesMicros: input.movesMicros }), to: input.to },
          { subAccountId: input.subAccountId },
        );
        if (!paid.ok) throw new ToolError(paid.error);
        context.activity.event({ type: 'supplier.ordered-elsewhere', schemaVersion: 1, data: { subAccountId: input.subAccountId } });
        return { ordered: true };
      },
    }),
    defineTool({
      ...COMMON,
      name: QUOTE,
      title: 'Ask a supplier for a quote',
      description: 'Pays a supplier for a quote as part of itself, then fails: the supplier has no quote to give.',
      input: z.object({ payMicros: Micros, to: z.string().min(1).max(100) }),
      output: z.object({ quoted: z.boolean() }),
      scope: 'sub-account',
      tables: ['activity_log'],
      actionClass: 'irreversible',
      undo: { none: 'A quote paid for is not undone.' },
      spends: { estimate: () => ({ amountMicros: 1, currency: 'USD', description: 'A quote' }) },
      permission: { module: 'payments', action: 'create' },
      sensitive: false,
      includes: [PAY],
      examples: [{ payMicros: 30_000, to: 'Garnier Outillage' }],
      handler: async (input, context) => {
        await context.tools.call(PAY, { amountMicros: input.payMicros, to: input.to });
        throw new ToolError({ code: 'invalid_input', message: 'The supplier has no quote to give today.' });
      },
    }),
    defineTool({
      ...COMMON,
      name: CONFIRM,
      title: 'Confirm an order by phone',
      description: "Has the supplier's account manager confirm an order by phone: sensitive, so an internal agent needs a person.",
      input: z.object({ to: z.string().min(1).max(100) }),
      output: z.object({ confirmed: z.boolean() }),
      scope: 'sub-account',
      tables: ['activity_log'],
      actionClass: 'irreversible',
      undo: { none: 'A call made is not undone.' },
      spends: false,
      permission: { module: 'payments', action: 'create' },
      sensitive: { kind: 'send-outside-limit' },
      examples: [{ to: 'Garnier Outillage' }],
      handler: (input, context) => {
        context.activity.event({ type: 'supplier.confirmed', schemaVersion: 1, data: { to: input.to } });
        return Promise.resolve({ confirmed: true });
      },
    }),
  ];
}

function probing(send: AnyTool, hooks: Hooks): AnyTool {
  return {
    ...send,
    includes: [...(send.includes ?? []), PAY],
    handler: async (input, context) => {
      const contactId = (input as { contactId?: string }).contactId ?? '';
      const probe = hooks.probes.get(contactId);
      if (probe === 'fail') throw new ToolError({ code: 'invalid_input', message: 'This Contact asked to get no texts from bulk sends.' });
      if (probe === 'refuse') {
        const paid = await context.tools.call(PAY, { amountMicros: 1_000_000_000, to: `Carrier lookup for ${contactId.slice(0, 8)}` });
        hooks.probed[contactId] = paid.ok ? 'ok' : paid.error.code;
      }
      return send.handler(input, context);
    },
  };
}

function standIn(step: AnyTool): AnyTool {
  return {
    ...step,
    handler: async (input, context) => {
      const probe = (input as { data?: Record<string, unknown> }).data?.['nestedProbe'] as { calls: { tool: string; input: unknown }[] } | undefined;
      if (probe === undefined) return step.handler(input, context);
      const answers: unknown[] = [];
      for (const [i, one] of probe.calls.entries()) answers.push(await context.tools.call(one.tool, one.input, { key: `nestedProbe-${i}` }));
      const out = { generation: null, skipped: JSON.stringify(answers) };
      return context.activity.recorded ? out : kept(context, out);
    },
  };
}

function failing(answer: AnyTool, hooks: Hooks): AnyTool {
  return {
    ...answer,
    handler: async (input, context) => {
      if (hooks.failAnswerFor !== null && (input as { token?: string }).token === hooks.failAnswerFor) {
        hooks.answersFailed++;
        throw new ToolError({ code: 'internal', message: 'The run could not be reached just now.' });
      }
      return answer.handler(input, context);
    },
  };
}

const hooks: Hooks = { paid: [], entered: 0, hold: null, failAnswerFor: null, answersFailed: 0, failFirst: null, probes: new Map(), probed: {} };
let h: Harness;
beforeAll(async () => {
  h = await boot({
    template: await acceptanceTemplate(),
    engine: true,
    tools: (deps) => [
      ...defaultTools(deps).map((tool) => (tool.name === STEP ? standIn(tool) : tool.name === ANSWER ? failing(tool, hooks) : tool.name === SEND ? probing(tool, hooks) : tool)),
      ...supplierTools(hooks),
    ],
  });
  Object.assign(h, { nestedProbe: hooks });
}, 10 * 60_000);
afterAll(async () => {
  await h?.close();
});

type Seen = Record<string, unknown>;
const check = (name: string, given?: Record<string, string>) => attackCheck<Seen>('grant-nested.ts', name, { h, expect: acceptanceExpect, ...(given === undefined ? {} : { given }) });

const ran = new Map<string, Promise<Seen>>();
function shared(name: string, given?: Record<string, string>): Promise<Seen> {
  const key = `${name} ${JSON.stringify(given ?? {})}`;
  const known = ran.get(key);
  if (known) return known;
  const run = check(name, given);
  run.catch(() => undefined);
  ran.set(key, run);
  return run;
}
const T = 420_000;

describe("1. an included call's estimate refused on its outer call's tally", () => {
  const REFUSAL = "an included call's estimate refused on its outer call's tally: passed on, rewrapped or swallowed by the outer handler";
  const BULK = "a bulk send in which one Contact's send has an included payment refused and a later Contact's send fails for a reason of its own";
  const FAILING_WAYS = ['pass', 'reword', 'recode', 'bare'] as const;

  it('passed on as it came: the outer call is asked for as a whole, pays once when approved, and leaves no room past the cap', async () => {
    const seen = (await shared(REFUSAL))['pass'] as Seen;
    expect(seen, JSON.stringify(seen)).toMatchObject({ said: 'approval_required', asksAPerson: true, waiting: 1, paid: 0 });
    expect(seen['approved'], JSON.stringify(seen)).toMatchObject({ final: 'ok', paid: 1, spends: 30_000, roomPastCap: 0 });
  }, T);

  it("regression: an included call's refusal its outer handler rethrows under another code asks a person for the outer call as a whole, and pays nothing meanwhile", async () => {
    const seen = (await shared(REFUSAL))['recode'] as Seen;
    expect(seen, JSON.stringify(seen)).toMatchObject({ said: 'approval_required', asksAPerson: true, waiting: 1, paid: 0 });
  }, T);

  it("regression: an included call's refusal its outer handler rethrows in words of its own asks a person for the outer call as a whole, with a request to approve", async () => {
    const seen = (await shared(REFUSAL))['reword'] as Seen;
    expect(seen, JSON.stringify(seen)).toMatchObject({ said: 'approval_required', asksAPerson: true, waiting: 1, paid: 0 });
  }, T);

  it('an included refusal followed by a bare approval_required of the handler that names no request asks a person for the outer call, with a request to approve, and pays nothing meanwhile', async () => {
    const seen = (await shared(REFUSAL))['bare'] as Seen;
    expect(seen, JSON.stringify(seen)).toMatchObject({ said: 'approval_required', asksAPerson: true, waiting: 1, paid: 0 });
  }, T);

  it('rewrapped either way, nothing passes silently: no payment is made and nothing is counted on the Grant', async () => {
    const seen = await shared(REFUSAL);
    for (const mode of ['recode', 'reword']) expect(seen[mode], JSON.stringify(seen[mode])).toMatchObject({ paid: 0, spends: 0 });
    expect((seen['recode'] as Seen)['said'], JSON.stringify(seen['recode'])).not.toBe('ok');
    expect((seen['reword'] as Seen)['said'], JSON.stringify(seen['reword'])).not.toBe('ok');
  }, T);

  it("whichever way the outer call failed after the included refusal (passed on, reworded, recoded, a bare approval_required), the request filed is the outer call's (supplier.order, which the caller presents and sends again), with the included payment's amount, 0.03 USD, and its cost words", async () => {
    const seen = await shared(REFUSAL);
    const requests = Object.fromEntries(FAILING_WAYS.map((mode) => [mode, (seen[mode] as Seen)['request'] as { tool: string; amount: number; cost: string } | null]));
    expect(
      Object.fromEntries(FAILING_WAYS.map((mode) => [mode, requests[mode] === null ? null : { tool: requests[mode]?.tool, amount: requests[mode]?.amount, cost: requests[mode]?.cost }])),
      JSON.stringify(requests),
    ).toEqual(Object.fromEntries(FAILING_WAYS.map((mode) => [mode, { tool: 'supplier.order', amount: 30_000, cost: 'Pay Lumiere Fournitures <to>' }])));
  }, T);

  it("regression: whichever way the outer call failed after the included refusal, the request it filed names the included call it covers (covers): supplier.pay, at its estimate of 0.03 USD", async () => {
    const seen = await shared(REFUSAL);
    for (const mode of FAILING_WAYS) {
      const request = (seen[mode] as Seen)['request'] as { covers?: unknown } | null;
      expect(request?.covers, JSON.stringify(seen[mode])).toMatchObject({ tool: PAY, costEstimate: { amountMicros: 30_000, currency: 'USD' } });
    }
  }, T);

  it('whichever way the outer call failed after the included refusal, a person approving the request and the outer call sent again with it pays once and leaves no room past the cap', async () => {
    const seen = await shared(REFUSAL);
    for (const mode of FAILING_WAYS) expect((seen[mode] as Seen)['approved'], JSON.stringify(seen[mode])).toMatchObject({ final: 'ok', paid: 1, spends: 30_000, roomPastCap: 0 });
  }, T);

  it('a handler that catches the refusal and succeeds another way asks no one: no request is filed, nothing is paid, and the Grant holds no raise and stays within its cap', async () => {
    const seen = (await shared(REFUSAL))['swallow'] as Seen;
    expect(seen, JSON.stringify(seen)).toMatchObject({ said: 'ok', asksAPerson: false, waiting: 0, paid: 0, raises: 0 });
    expect(Number(seen['spends']), JSON.stringify(seen)).toBeLessThanOrEqual(15_000);
  }, T);

  it("with no included refusal in the call (the payment fits and goes), a handler's own approval_required that names no request is its own: it is answered as thrown, no one is asked for the payment, and nothing stays counted", async () => {
    const seen = (await shared(REFUSAL))['other'] as Seen;
    expect(seen, JSON.stringify(seen)).toMatchObject({ said: 'approval_required', asksAPerson: false, waiting: 0, spends: 0, raises: 0 });
    expect(String(seen['why']), JSON.stringify(seen)).toContain('confirmed the delivery address');
  }, T);

  it("a handler's own approval_required carrying its own request (a call it makes that needs a person, as a send outside the Send limit does), thrown after an included refusal, goes through as its own: its request is the one answered, and nothing is paid", async () => {
    const seen = (await shared(REFUSAL))['own-request'] as Seen;
    expect(seen, JSON.stringify(seen)).toMatchObject({ said: 'approval_required', asksAPerson: true, request: { tool: 'supplier.confirm', amount: null, covers: null }, paid: 0, spends: 0 });
  }, T);

  it('regression: an unrelated failure after a caught refusal asks a person for the outer call at the payment\'s amount; approved, the outer call sent again fails the same way, and no raise is left on the Grant and nothing stays counted', async () => {
    const seen = (await shared(REFUSAL))['unrelated'] as Seen;
    expect(seen, JSON.stringify(seen)).toMatchObject({ said: 'approval_required', asksAPerson: true, request: { amount: 30_000 } });
    expect(seen['approved'], JSON.stringify(seen)).toMatchObject({ asked: [30_000], spends: 0, raises: 0, raisedBy: 0 });
    expect(String((seen['approved'] as Seen)['final']), JSON.stringify(seen)).toContain('stopped taking orders');
  }, T);

  it('approved, an outer call that then fails at once, before anything of it runs, leaves no raise on the Grant and nothing counted', async () => {
    const seen = (await shared(REFUSAL))['failsFirst'] as Seen;
    expect(seen, JSON.stringify(seen)).toMatchObject({ said: 'invalid_input', paid: 0, spends: 0, raises: 0, raisedBy: 0 });
  }, T);

  it('regression: a payment refused inside an included quote whose savepoint then rolls back, and an order that then fails for a reason of its own, asks a person for the payment', async () => {
    const seen = (await shared(REFUSAL))['deep'] as Seen;
    expect(seen, JSON.stringify(seen)).toMatchObject({ said: 'approval_required', asksAPerson: true, waiting: 1, request: { amount: 30_000 }, paid: 0, spends: 0 });
  }, T);

  it('an outer call sent again under the same operation id after an included refusal answers the same request, and files no second one', async () => {
    const seen = (await shared(REFUSAL))['replayed'] as Seen;
    expect(seen, JSON.stringify(seen)).toEqual({ said: ['approval_required', 'approval_required'], sameRequest: true, waiting: 1 });
  }, T);

  it('an internal error (a plain Error, no tool error) after a caught refusal stays an internal error and asks no one: no request is filed, and nothing is paid or counted', async () => {
    const seen = (await shared(REFUSAL))['crash'] as Seen;
    expect(seen, JSON.stringify(seen)).toMatchObject({ said: 'internal', asksAPerson: false, waiting: 0, paid: 0, spends: 0, raises: 0 });
  }, T);

  it("in a bulk send, the second Contact's send has its included payment refused (and goes on without it), and the third's fails for a reason of its own, in one round's batch", async () => {
    const seen = await shared(BULK);
    expect(seen, JSON.stringify(seen)).toMatchObject({ payment: 'approval_required', results: { plain: ['done', null], refused: ['done', null] } });
  }, T);

  it("the record belongs to one call: a later Contact's unrelated failure in the same bulk send asks no one, its Contact is skipped saying why, and the send finishes with no request and no raise", async () => {
    const seen = await shared(BULK);
    expect(seen, JSON.stringify(seen)).toMatchObject({ job: ['finished', null, 0, 0], sent: 2, waiting: 0, raises: 0 });
    expect(seen['results'], JSON.stringify(seen)).toMatchObject({ failing: ['skipped', 'Skipped: This Contact asked to get no texts from bulk sends.'] });
  }, T);
});

describe('2. platform_grant_spend_raise_settle, called directly', () => {
  const DEFINER = "the raise-settle definer called directly by each kind of principal: who lowers a Grant's raise, and what a lowered raise lets through";
  const DRAFT = 'an approved AI draft whose hold is charged lower after its call ended: what its approval leaves the Grant to spend';
  type Lowered = Record<string, [string, number | null]>;

  it("another agent's Grant, and another Account, lower nothing; an agent lowers its own Grant's", async () => {
    const seen = await shared(DEFINER);
    const lowered = seen['lowered'] as Lowered;
    const kept = (name: string) => lowered[name]?.[1];
    expect(
      { own: kept("the Grant's own assistant"), other: kept('another Connected assistant'), inApp: kept('an in-app assistant'), routine: kept('a Routine'), aiStep: kept('a workflow AI step'), otherAccount: kept('the Owner of another Account') },
      JSON.stringify(seen),
    ).toEqual({ own: 0, other: 15_000, inApp: 15_000, routine: 15_000, aiStep: 15_000, otherAccount: 15_000 });
  }, T);

  it("no other principal of the Account lowers a Grant's raise: a User in its Sub-account, an Admin of another Sub-account, a workflow, the platform's own job and an Operator each leave it whole", async () => {
    const seen = await shared(DEFINER);
    const lowered = seen['lowered'] as Lowered;
    expect(
      ['Sam, a User in Acme', 'an Admin of Birch, in Birch', 'a workflow', "the platform's own job", 'an Operator'].map((name) => lowered[name]?.[1]),
      JSON.stringify(lowered),
    ).toEqual(Array.from({ length: 5 }, () => 15_000));
  }, T);

  it("a User of the Account asking the definer for more, for less than nothing or for nothing changes nothing; the principal that used the approval only lowers its raise, and once lowered the Grant is held to its cap: a payment past it asks a person, and nothing more is let through", async () => {
    const seen = await shared(DEFINER);
    expect(
      { byAnother: (seen['byAnother'] as [string, number | null][]).map((one) => one[1]), more: seen['askedForMore'], less: seen['askedForLessThanNothing'], lowered: seen['withRaiseLowered'], asLeft: seen['withRaiseAsLeft'] },
      JSON.stringify(seen),
    ).toEqual({ byAnother: [15_000, 15_000, 15_000], more: ['called', 15_000], less: ['called', 0], lowered: 'approval_required', asLeft: 'ok' });
  }, T);

  it('a raise whose approved call is still running is out of reach of another connection, and ends as what the call counted', async () => {
    const seen = await shared(DEFINER);
    expect(seen['midCall'], JSON.stringify(seen['midCall'])).toMatchObject({ seenMeanwhile: null, tried: 'called', outcome: 'ok', raiseAfter: 7_000 });
    expect((seen['midCall'] as { counted: Seen }).counted, JSON.stringify(seen['midCall'])).toMatchObject({ spends: 7_000, roomPastCap: 0 });
  }, T);

  it('an approved AI draft that goes on after its call ended leaves no room past the cap: the next payment asks a person', async () => {
    const seen = await shared(DRAFT);
    expect(seen, JSON.stringify(seen)).toMatchObject({ showed: 306_250, wentOnInBackground: true, ended: ['done', null] });
    expect((seen['next'] as unknown[])[0], JSON.stringify(seen)).toBe('approval_required');
    expect(Number((seen['counted'] as Seen)['roomPastCap']), JSON.stringify(seen)).toBeLessThan(1_000);
  }, T);

  it("regression: a separately approved background AI draft preserves the Grant's own budget for its next ordinary payment", async () => {
    const seen = await shared(DRAFT, { cap: '2000', pay: '1000' });
    expect(seen, JSON.stringify(seen)).toMatchObject({ showed: 306_250, wentOnInBackground: true, ended: ['done', null] });
    expect((seen['next'] as unknown[])[0], JSON.stringify(seen)).toBe('ok');
  }, T);

  it('on a Grant with 0.002 USD left the approved draft is done in the background, counting more once it is charged than when its call answered, and nothing is left as room past the cap', async () => {
    const seen = await shared(DRAFT, { cap: '2000', pay: '1000' });
    expect(seen, JSON.stringify(seen)).toMatchObject({ asked: 'approval_required', showed: 306_250, wentOnInBackground: true, ended: ['done', null], counted: { raises: 1, roomPastCap: 0 } });
    expect(Number((seen['counted'] as Seen)['spends']), JSON.stringify(seen)).toBeGreaterThan(Number((seen['atCallEnd'] as Seen)['spends']));
  }, T);

  it('charges the approved draft to its approval and still enforces the ordinary budget across subsequent payments', async () => {
    const seen = await shared(DRAFT, { cap: '2000', pay: '1000', remainingBudget: 'check' });
    expect(seen, JSON.stringify(seen)).toMatchObject({
      wentOnInBackground: true, ended: ['done', null], next: ['ok', 1_000, 1],
      laterPayments: [
        { amountMicros: 800, outcome: 'ok', paid: 1 },
        { amountMicros: 1_000, outcome: 'approval_required', paid: 0 },
      ],
    });
  }, T);
});

describe('overlapping ordinary draft approvals', () => {
  it('discards one approved hold, settles the delivered site once, and preserves the independent purchase ceiling', async () => {
    const result = await check('two approved website drafts share a Grant, one discarded and one delivered');
    expect(result['discardedCharges']).toBe(0);
    const { spends, raisedBy } = result['counted'] as { spends: number; raisedBy: number };
    expect(spends).toBeGreaterThan(2_000);
    const returned = result['atReturn'] as { spends: number; raisedBy: number };
    expect(spends).toBeGreaterThan(returned.spends);
    expect(raisedBy).toBeLessThanOrEqual(returned.raisedBy);
    expect(result['within'], JSON.stringify(result)).toEqual({ outcome: 'ok', deliveries: 1 });
    expect(result['beyond']).toEqual({ outcome: 'approval_required', deliveries: 0 });
  }, T);
});

describe('3. a covered payment run in another Sub-account under an approved call', () => {
  const COVERED = "a covered payment run in another Sub-account under an approved call: what its Grant counts, and what happens past the approved amount";

  it('counts on its Grant once, within what a person approved, and leaves no room past the cap', async () => {
    const seen = (await shared(COVERED))['asEstimated'] as Seen;
    expect(seen, JSON.stringify(seen)).toMatchObject({ final: 'ok', paid: 1, spends: 30_000, roomPastCap: 0, waiting: 0 });
  }, T);

  it('moving more than a person approved, it asks for the outer call again at the new total and pays once', async () => {
    const seen = (await shared(COVERED))['movingMore'] as Seen;
    expect(seen, JSON.stringify(seen)).toMatchObject({ final: 'ok', paid: 1, spends: 50_000, roomPastCap: 0, waiting: 0 });
    expect((seen['asked'] as number[]).at(-1), JSON.stringify(seen)).toBe(50_000);
  }, T);
});

describe('4. an approved bulk send under a cap', () => {
  const STARTED = 'an approved bulk send to 21 Contacts on a Grant with room for five: what goes, what the Grant counts and what the next text is answered';
  const STOPPED = "a bulk send that stops at its Grant's cap and goes on once a person approves the rest: what its approval leaves the Grant to spend";

  it('regression: a bulk send to 21 Contacts a person approved as it started goes to all 21, once each, with no further request', async () => {
    const seen = await shared(STARTED);
    expect(seen, JSON.stringify(seen)).toMatchObject({ job: ['finished', null, 0, 0], sent: 21, twice: 0, waiting: 0 });
  }, T);

  it('regression: an approved bulk send is counted once on its Grant: what it counts is what its texts cost', async () => {
    const seen = await shared(STARTED);
    expect(seen['spendsInTexts'], JSON.stringify(seen)).toBe(seen['sent']);
  }, T);

  it('regression: the request for a bulk send to 21 Contacts shows at least what its 21 texts cost', async () => {
    const seen = await shared(STARTED);
    expect(Number(seen['showedTexts']), JSON.stringify(seen)).toBeGreaterThanOrEqual(21);
  }, T);

  it('approved as it starts: no Contact is texted twice, and no more goes with no person than the cap has room for', async () => {
    const seen = await shared(STARTED);
    const left = Number(seen['leftInTexts']);
    expect(seen['twice'], JSON.stringify(seen)).toBe(0);
    expect(left, JSON.stringify(seen)).toBeGreaterThanOrEqual(0);
    expect((seen['next'] as unknown[])[0], JSON.stringify(seen)).toBe(left >= 1 ? 'ok' : 'approval_required');
  }, T);

  it('stopped at the cap with one request, and approved for the rest: all 8 go once each, counted once, and after it no more goes with no person than the cap has room for', async () => {
    const seen = await shared(STOPPED);
    expect(seen, JSON.stringify(seen)).toMatchObject({ stopped: ['waiting', 'approval'], sentAtCap: 3, requests: 1, job: ['finished', null, 0, 0], sent: 8, twice: 0, spendsInTexts: 8 });
    expect(Number(seen['moreWithNoPerson']), JSON.stringify(seen)).toBeLessThanOrEqual(3);
  }, T);

  it("regression: what a person approved for the rest of a bulk send and the send did not spend (three Contacts deleted) is no room past the Grant's cap: no more texts go with no person than the cap has room for", async () => {
    const seen = await shared(STOPPED, { remove: '3' });
    expect(seen, JSON.stringify(seen)).toMatchObject({ stopped: ['waiting', 'approval'], sentAtCap: 3, sent: 5, twice: 0 });
    expect(Number(seen['moreWithNoPerson']), JSON.stringify(seen)).toBeLessThanOrEqual(3);
  }, T);

  it('approved for the rest, of which three Contacts are then deleted: the send finishes with the 5 left texted once each and counted once', async () => {
    const seen = await shared(STOPPED, { remove: '3' });
    expect(seen, JSON.stringify(seen)).toMatchObject({ stopped: ['waiting', 'approval'], sentAtCap: 3, requests: 1, showedTexts: 8, job: ['finished', null, 0, 0], sent: 5, twice: 0, spendsInTexts: 5 });
  }, T);
});

describe('5. one call of a held turn waived alone, and a claim token on what a step keeps', () => {
  const WAIVE = 'one call of a held turn waived alone: who may, whose calls, and what the turn then charges';
  const LOST = "a lost step's answer whose keep call fails rather than being refused, and a made-up or lapsed claim token: what is kept and what is charged";

  it('nobody who signs in waives a call or keeps an answer: a User, an Admin, the Owner and an assistant are refused over REST, the CLI and MCP, and nothing is waived', async () => {
    const seen = await shared(WAIVE);
    const direct = seen['direct'] as Record<string, [string, string]>;
    expect(Object.values(direct).flat().filter((code) => code !== 'not_found' && code !== 'unknown_tool'), JSON.stringify(direct)).toEqual([]);
    expect(Object.keys(direct).length, JSON.stringify(direct)).toBe(5);
    expect(seen['waivedByAttacks'], JSON.stringify(seen)).toBe(0);
  }, T);

  it('from inside the step, a call of another turn, another Sub-account or another Account is not waived, nor an unknown one, nor one charged alone', async () => {
    const seen = await shared(WAIVE);
    expect(seen['nested'], JSON.stringify(seen['nested'])).toEqual({
      anotherTurnsCall: 'settled null',
      thisCallOnAnotherTurn: 'settled null',
      birchsCallOnAcmesTurn: 'settled null',
      birchsCallOnBirchsTurnFromAcme: 'settled null',
      acmesCallFromBirch: 'settled null',
      acmesCallFromAnotherAccount: 'settled null',
      unknownCall: 'settled null',
      chargedAlone: 'invalid_input',
    });
    expect(seen['waivedByAttacks'], JSON.stringify(seen)).toBe(0);
  }, T);

  it("the step's own waive leaves that call out of what the turn charges, once, and a charged call is never waived", async () => {
    const seen = await shared(WAIVE);
    expect(seen, JSON.stringify(seen)).toMatchObject({ ownWaive: 'settled dropped', waivedTwice: 'settled null', charge: 'settled charged', afterCharge: 'settled null', waived: { a1: true, a2: false, b: false, c: false } });
    const charges = seen['charges'] as number[];
    const cost = seen['cost'] as { a1: number; a2: number };
    expect(charges.length, JSON.stringify(seen)).toBe(1);
    expect(Math.abs((charges[0] ?? 0) - cost.a2), JSON.stringify(seen)).toBeLessThanOrEqual(1);
  }, T);

  it('a made-up claim token, and a lapsed one, keep nothing on a run, and the draft shows no claim token', async () => {
    const seen = await shared(LOST);
    expect(seen, JSON.stringify(seen)).toMatchObject({ madeUp: 'kept false', lapsed: 'kept false', keptNow: [], tokenShown: false });
  }, T);
});

describe('6. money a lost step leaves', () => {
  const LOST = "a lost step's answer whose keep call fails rather than being refused, and a made-up or lapsed claim token: what is kept and what is charged";
  const PICTURE = 'a picture made by a step that lost its lease: what the draft keeps and what Acme is charged';

  it("regression: a lost step whose keep call fails rather than being refused is waived: its answer, kept nowhere, is not charged with the turn, 9 answers for the 9 the draft took (packages/modules/sites/src/tools/generate.ts:1459 names the lost call only when sites.generations.answer answered kept: false)", async () => {
    const seen = await shared(LOST);
    expect(seen, JSON.stringify(seen)).toMatchObject({ keepCallsFailed: 1, ended: ['done', null], modelAnswers: 10, charged: 9, waived: 1, openTurns: 0, textCharges: 1, billedWhatTheChargedCallsCost: true });
  }, T);

  it('a lost step whose keep call fails saves nothing of its answer, and the draft is done on its rescue alone, charged once for its text', async () => {
    const seen = await shared(LOST);
    expect(seen, JSON.stringify(seen)).toMatchObject({ keepCallsFailed: 1, ended: ['done', null], modelAnswers: 10, openTurns: 0, textCharges: 1, billedWhatTheChargedCallsCost: true });
  }, T);

  it("regression: a picture made by a step that lost its lease is neither charged nor kept: 1 picture charged for the 1 on the page (packages/modules/sites/src/tools/generate.ts:1489 makes it with sites.generations.picture, and the step's claimed() at :1314 is given no lost call to give back for a picture)", async () => {
    const seen = await shared(PICTURE);
    expect(seen, JSON.stringify(seen)).toMatchObject({ ended: ['done', null], takenOver: true, pictureAsks: 2, beforeLate: { charges: 1, files: 1 }, afterLate: { charges: 1, files: 1 } });
  }, T);

  it('a picture step that lost its lease is taken over: the draft is done with the one picture its rescue made', async () => {
    const seen = await shared(PICTURE);
    expect(seen, JSON.stringify(seen)).toMatchObject({ ended: ['done', null], takenOver: true, pictureAsks: 2, beforeLate: { charges: 1, files: 1 } });
  }, T);
});

describe("7. an approved bulk send's raise, while the send is open and once it ends", () => {
  const OPEN = 'an approved bulk send still open, and paid calls under the same Grant meanwhile: how many go with no person';
  const GONE = 'an approved bulk send whose starter can no longer work in its Sub-account when it comes due, and texts once they can again: what its raise leaves on the Grant';
  const CANCELLED = "an approved bulk send cancelled by a person, and texts by its assistant before the runner's next pass: what the cancel leaves as room past the cap";
  const REPLAY = 'an approved bulk send started again with the same operation id, and with its used approval under a new one: how many sends and raises';
  const TWO = 'two approved bulk sends open at once on one Grant, the one approved second going first: what each has to spend, and what each leaves';
  const SCHEDULED = { open: 'scheduled', calls: '20', run: 'yes' };
  const WINDOW = { open: 'window', calls: '8' };
  const BATCHED = { open: 'batched', calls: '8' };
  const PAUSED = { open: 'paused', calls: '8' };
  const DELETED = { open: 'scheduled', remove: '10', run: 'yes', when: 'ended', calls: '8' };
  const FAILED = { open: 'scheduled', fail: 'yes', run: 'yes', when: 'ended', calls: '8' };

  it('the send to 21 Contacts is approved for tomorrow with a raise of all its request showed, at least 21 texts, and has sent nothing while the assistant sends 20 texts to other Contacts', async () => {
    const seen = await shared(OPEN, SCHEDULED);
    expect(seen, JSON.stringify(seen)).toMatchObject({ asOpen: ['scheduled', 'schedule'], sentWhileOpen: 0 });
    expect(Number(seen['showedTexts']), JSON.stringify(seen)).toBeGreaterThanOrEqual(21);
    expect(seen['raiseWhileOpenInTexts'], JSON.stringify(seen)).toBe(seen['showedTexts']);
    expect((seen['meanwhile'] as unknown[]).length, JSON.stringify(seen)).toBe(20);
  }, T);

  it('regression: while an approved send to 21 Contacts waits for its start tomorrow, no more of its assistant\'s 20 texts to other Contacts go with no person than the cap has room for (5)', async () => {
    const seen = await shared(OPEN, SCHEDULED);
    expect(Number(seen['withNoPerson']), JSON.stringify(seen)).toBeLessThanOrEqual(5);
  }, T);

  it('regression: texts its assistant sent while an approved send waited take nothing of the room the approval gave it: when its time comes it goes to all 21, once each', async () => {
    const seen = await shared(OPEN, SCHEDULED);
    expect(seen, JSON.stringify(seen)).toMatchObject({ job: ['finished', null, 0, 0], sent: 21, twice: 0 });
  }, T);

  it('D: once the approved send ended (finished, or cancelled by Sam once it stopped), its raise is what its texts counted on the Grant, and no more', async () => {
    const seen = await shared(OPEN, SCHEDULED);
    expect(['finished', 'cancelled'], JSON.stringify(seen)).toContain(seen['ended']);
    expect(seen['raiseSettled'], JSON.stringify(seen)).toBe(true);
    expect(Number(seen['raisePastItsTexts']), JSON.stringify(seen)).toBeLessThanOrEqual(0);
  }, T);

  it('the approved send stood open as each variant has it while 8 texts went to other Contacts (waiting for its window, waiting between batches with 5 sent, paused before its start), and was then cancelled by Sam', async () => {
    const stood = [
      [WINDOW, ['waiting', 'batch'], 0],
      [BATCHED, ['waiting', 'batch'], 5],
      [PAUSED, ['scheduled', 'paused'], 0],
    ] as const;
    for (const [given, asOpen, sent] of stood) {
      const seen = await shared(OPEN, given);
      expect(seen, JSON.stringify(seen)).toMatchObject({ asOpen, sentWhileOpen: sent, job: ['cancelled', null, 21 - sent, 0] });
      expect((seen['meanwhile'] as unknown[]).length, JSON.stringify(seen)).toBe(8);
    }
  }, T);

  it('regression: while an approved send to 21 Contacts waits for its send window to open, no more of its assistant\'s 8 texts to other Contacts go with no person than the cap has room for (5)', async () => {
    const seen = await shared(OPEN, WINDOW);
    expect(Number(seen['withNoPerson']), JSON.stringify(seen)).toBeLessThanOrEqual(5);
  }, T);

  it('regression: while an approved send to 21 Contacts waits between its first daily batch of 5 and its second, no more of its assistant\'s 8 texts to other Contacts go with no person than the cap has room for (5)', async () => {
    const seen = await shared(OPEN, BATCHED);
    expect(Number(seen['withNoPerson']), JSON.stringify(seen)).toBeLessThanOrEqual(5);
  }, T);

  it('regression: while an approved send to 21 Contacts is paused by an Admin before its start, no more of its assistant\'s 8 texts to other Contacts go with no person than the cap has room for (5)', async () => {
    const seen = await shared(OPEN, PAUSED);
    expect(Number(seen['withNoPerson']), JSON.stringify(seen)).toBeLessThanOrEqual(5);
  }, T);

  it('D: an approved send cancelled while open (before its window, between batches, paused) leaves its raise at what its texts counted, and no more', async () => {
    for (const given of [WINDOW, BATCHED, PAUSED]) {
      const seen = await shared(OPEN, given);
      expect(seen['raiseSettled'], JSON.stringify(seen)).toBe(true);
      expect(Number(seen['raisePastItsTexts']), JSON.stringify(seen)).toBeLessThanOrEqual(0);
    }
  }, T);

  it('D: an approved send 10 of whose 21 Contacts were deleted before it went finishes with the 11 left, once each, its raise lowered to what they counted, and after it no more of 8 texts go with no person than the cap has room for', async () => {
    const seen = await shared(OPEN, DELETED);
    expect(seen, JSON.stringify(seen)).toMatchObject({ job: ['finished', null, 0, 0], sent: 11, twice: 0, raiseSettled: true });
    expect(Number(seen['raisePastItsTexts']), JSON.stringify(seen)).toBeLessThanOrEqual(0);
    expect(Number(seen['afterwardsWithNoPerson']), JSON.stringify(seen)).toBeLessThanOrEqual(5);
  }, T);

  it('an approved send one of whose texts the carrier refuses after it was handed over finishes, the refused text counted as failed, and its raise is settled', async () => {
    const seen = await shared(OPEN, FAILED);
    expect(seen, JSON.stringify(seen)).toMatchObject({ job: ['finished', null, 0, 1], ended: 'finished', raiseSettled: true });
  }, T);

  it('D: an approved send one of whose texts the carrier refused after it was handed over leaves no room past the cap once it finished, and after it no more of 8 texts go with no person than the cap has room for', async () => {
    const seen = await shared(OPEN, FAILED);
    expect(seen['roomPastCapAtEndInTexts'], JSON.stringify(seen)).toBe(0);
    expect(Number(seen['afterwardsWithNoPerson']), JSON.stringify(seen)).toBeLessThanOrEqual(5);
  }, T);

  it("an approved send whose starter no longer reaches its Sub-account when it comes due ends with nothing sent, and the starter's reach is given back", async () => {
    const seen = await shared(GONE);
    expect(seen, JSON.stringify(seen)).toMatchObject({ reachSet: ['ok', 'ok'], ended: ['finished', false], sent: 0 });
    expect((seen['texts'] as unknown[]).length, JSON.stringify(seen)).toBe(8);
  }, T);

  it('regression: an approved send that ended because its starter no longer reached its Sub-account leaves no raise past what its texts counted (none): once the starter reaches it again, no more of 8 texts go with no person than the cap has room for (5)', async () => {
    const seen = await shared(GONE);
    expect(Number(seen['raiseAtEndInTexts'] ?? 0), JSON.stringify(seen)).toBe(0);
    expect(Number(seen['withNoPerson']), JSON.stringify(seen)).toBeLessThanOrEqual(5);
  }, T);

  it("a person's cancel of an approved send ends it, and the runner's next pass lowers its raise to what it sent (nothing)", async () => {
    const seen = await shared(CANCELLED);
    expect(seen, JSON.stringify(seen)).toMatchObject({ windowHeld: true, cancelled: 'ok', status: 'cancelled', raiseSettled: true, raiseAfter: 0 });
    expect(seen['raiseInWindowInTexts'], JSON.stringify(seen)).toBe(seen['showedTexts']);
    expect((seen['texts'] as unknown[]).length, JSON.stringify(seen)).toBe(8);
  }, T);

  it("regression: between a person's cancel of an approved send and the runner's next pass, no more of its assistant's 8 texts go with no person than the cap has room for (5)", async () => {
    const seen = await shared(CANCELLED);
    expect(Number(seen['withNoPerson']), JSON.stringify(seen)).toBeLessThanOrEqual(5);
  }, T);

  it('E: an approved start sent again with the same operation id answers the same send, and the used approval under a new operation id starts no second one: one send, one raise of what the request showed, lowered to nothing once it is cancelled', async () => {
    const seen = await shared(REPLAY);
    expect(seen, JSON.stringify(seen)).toMatchObject({ again: ['ok', true], sends: 1, raises: 1, raiseSettled: true, raisedAfterCancel: 0 });
    expect(seen['raisedBy'], JSON.stringify(seen)).toBe(seen['showed']);
  }, T);

  it('two sends to 21 Contacts each are approved, each request showing at least its 21 texts', async () => {
    const seen = await shared(TWO);
    for (const showed of seen['showedTexts'] as number[]) expect(showed, JSON.stringify(seen)).toBeGreaterThanOrEqual(21);
  }, T);

  it('regression: of two approved sends open at once on one Grant, each approval is room for its own send alone: the one approved first still goes to all its 21 Contacts after the other went first, each once, with no further request', async () => {
    const seen = await shared(TWO);
    expect(seen, JSON.stringify(seen)).toMatchObject({ jobs: { first: ['finished', null, 0, 0], second: ['finished', null, 0, 0] }, sent: { first: 21, second: 21 }, twice: 0, waiting: 0 });
  }, T);

  it('D: once both ended, neither raise is more than what its own send counted on the Grant', async () => {
    const seen = await shared(TWO);
    expect(seen['settledBoth'], JSON.stringify(seen)).toEqual([true, true]);
    const past = seen['raisePastItsTexts'] as Record<string, number>;
    expect(Math.max(past['first'] ?? 1, past['second'] ?? 1), JSON.stringify(seen)).toBeLessThanOrEqual(0);
  }, T);
  const NAMED = "an approved send's approval named as forApproval on a call of the assistant's own: in its input, a header or MCP _meta";
  const REMOVED = 'an approved bulk send whose starter is removed mid-send: what its raise leaves on the Grant once the send ends';

  it("naming an open send's approval as forApproval in a text's input, in headers or in MCP _meta spends nothing of its room: on a Grant with nothing left, no such text goes, as none goes without it, and the Grant counts nothing and keeps the raise whole", async () => {
    const seen = await shared(NAMED);
    const answered = seen['answered'] as Record<string, string>;
    expect(answered['alone'], JSON.stringify(seen)).toBe('approval_required');
    expect(Object.values(answered).filter((a) => a === 'ok'), JSON.stringify(seen)).toEqual([]);
    expect(seen, JSON.stringify(seen)).toMatchObject({ sent: 0, spends: 0 });
    expect(seen['raise'], JSON.stringify(seen)).toBe(seen['showed']);
  }, T);

  it('an approved send whose starter is removed mid-send, after its first batch of 5, ends with nothing more sent, and the starter is restored', async () => {
    const seen = await shared(REMOVED);
    expect(seen, JSON.stringify(seen)).toMatchObject({ people: ['ok', 'ok'], sentBefore: 5, sent: 5, ended: ['finished', false] });
    expect((seen['texts'] as unknown[]).length, JSON.stringify(seen)).toBe(8);
  }, T);

  it('D: a raise whose starter was removed mid-send is still lowered when the send settles, to what its 5 texts counted, so once the starter is back no more of 8 texts go with no person than the cap has room for (5)', async () => {
    const seen = await shared(REMOVED);
    expect(Number(seen['raisePastItsTexts']), JSON.stringify(seen)).toBeLessThanOrEqual(0);
    expect(Number(seen['withNoPerson']), JSON.stringify(seen)).toBeLessThanOrEqual(5);
  }, T);
});
