// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { afterAll, afterEach, beforeAll, describe, expect, it } from 'vitest';
import type { BootOptions, Harness } from '../src/index.ts';
import { INVARIANTS, checkTool, type InvariantId } from '../src/invariants/index.ts';
import { indexTools, type PermissionCheck, type Registry } from '@mados/tools';
import { bootWithFixture, type FixtureFlaws } from './fixture-tools.ts';

let open: Harness | null = null;

afterEach(async () => {
  await open?.close();
  open = null;
});

async function bootFixture(flaws: FixtureFlaws = {}, options: Omit<BootOptions, 'tools'> = {}): Promise<Harness> {
  open = await bootWithFixture(flaws, options);
  return open;
}

const reachOnly = (check: PermissionCheck): PermissionCheck => ({
  async check(request) {
    const decision = await check.check(request);
    return decision.outcome === 'deny' && decision.as !== 'not-found' ? { outcome: 'allow' } : decision;
  },
});

const ignoresTakenActions = (check: PermissionCheck): PermissionCheck => ({
  async check(request) {
    if (request.via && request.via.length > 0) return { outcome: 'allow' };
    return check.check(request);
  },
});

const ignoresNestedIn = (registry: Registry): Registry =>
  indexTools(
    registry.tools.map((tool) => {
      const open = { ...tool };
      delete open.nestedIn;
      return open;
    }),
  );

const refusalAnswers = (registry: Registry): Registry =>
  indexTools(registry.tools.map((tool) => (tool.refusesByContract === undefined ? tool : { ...tool, handler: () => Promise.resolve({ done: false }) })));

const ingressThroughRun = (registry: Registry): Registry =>
  indexTools(
    registry.tools.map((tool) => {
      const open = { ...tool };
      delete open.ingress;
      return open;
    }),
  );

const portalServesAll = (registry: Registry): Registry =>
  indexTools(registry.tools.map((tool) => (tool.visitor?.host === true ? { ...tool, visitor: { ...tool.visitor, portalHost: true as const } } : tool)));



const fixtureRegistry = await (async () => {
  const h = await bootWithFixture();
  try {
    return h.registry;
  } finally {
    await h.close();
  }
})();

describe('the fixture tools keep every invariant', () => {
  for (const tool of fixtureRegistry.tools) {
    describe(tool.name, () => {
      let h: Harness;
      beforeAll(async () => {
        h = await bootWithFixture();
      });
      afterAll(async () => {
        await h.close();
      });
      for (const rule of INVARIANTS.filter((candidate) => candidate.applies(tool, fixtureRegistry))) {
        it(`passes ${rule.id}`, async () => {
          await expect(checkTool(h, rule.id, tool.name), `${tool.name} ${rule.id}`).resolves.toBeUndefined();
        });
      }
      it('leaves no unexpected background errors', () => {
        expect(h.unexpectedErrors.filter((e) => !/refused this Activity log entry on purpose/.test(String(e.error)))).toEqual([]);
      });
    });
  }
});

interface Variant {
  invariant: InvariantId;
  broken: string;
  tool: string;
  flaws?: FixtureFlaws;
  options?: Omit<BootOptions, 'tools'>;
  caught: RegExp;
}

const VARIANTS: Variant[] = [
  {
    invariant: 'nested-only',
    broken: 'a runtime that runs a nestedIn tool on its own',
    tool: 'fixture.archive',
    options: { runtimeRegistry: ignoresNestedIn },
    caught: /fixture\.archive called on its own, outside fixture\.add, over (rest|cli|mcp)/,
  },
  {
    invariant: 'isolation',
    broken: 'a read without the tenant filter',
    tool: 'fixture.get',
    flaws: { tenantFilter: false },
    caught: /named Acme's object: it must look exactly like a missing one/,
  },
  {
    invariant: 'isolation',
    broken: 'a write without the tenant filter',
    tool: 'fixture.remove',
    flaws: { tenantFilter: false },
    caught: /it must look exactly like a missing one|changed it/,
  },
  {
    invariant: 'isolation',
    broken: 'a sensitive write that finds items in any Sub-account of the Account',
    tool: 'fixture.purge',
    flaws: { accountOnly: true },
    caught: /Owner of Harbor in Birch over (rest|cli) named Acme's object: it must look exactly like a missing one/,
  },
  {
    invariant: 'activity-log',
    broken: 'a write that records its change as an event only',
    tool: 'fixture.add',
    flaws: { record: 'event-only' },
    caught: /succeeded and changed something, but its Activity log entry records no change/,
  },
  {
    invariant: 'undo',
    broken: 'a write that records its change as an event only',
    tool: 'fixture.remove',
    flaws: { record: 'event-only' },
    caught: /changed the object but recorded no change, so its undo cannot put it back/,
  },
  {
    invariant: 'activity-log',
    broken: 'a runtime that drops the Activity log entry',
    tool: 'fixture.add',
    options: { runtimeFault: 'lose-entry' },
    caught: /left 0 Activity log entries/,
  },
  {
    invariant: 'activity-log',
    broken: 'a write that changes in a transaction of its own',
    tool: 'fixture.add',
    flaws: { log: 'separate-transaction' },
    caught: /its change was kept, so the change and its entry are not one transaction/,
  },
  {
    invariant: 'activity-log',
    broken: 'a tool whose work runs as another principal, which writes no entry as it',
    tool: 'fixture-runs.start',
    flaws: { work: 'none' },
    caught: /fixture-runs\.start declares that its work runs as system \(runsAs\), but in \d+ successes its work wrote no Activity log entry as system/,
  },
  {
    invariant: 'activity-log',
    broken: "a tool whose work's entry as another principal names another run",
    tool: 'fixture-runs.start',
    flaws: { work: 'unlinked' },
    caught: /an Activity log entry its work wrote as system \(fixture-runs\.step\) has no line for the work \S+ nor a fixture-run-step line whose e2e_fixture_run_steps\.run_id is it/,
  },
  {
    invariant: 'undo',
    broken: 'an undo tool that does not undo',
    tool: 'fixture.remove',
    flaws: { restoreWorks: false },
    caught: /then its undo fixture.restore must leave the object as it was/,
  },
  {
    invariant: 'undo',
    broken: 'an undo declared to bring the item back paused that brings it back active',
    tool: 'fixture-shelf.remove',
    flaws: { shelfRestore: 'active' },
    caught: /fixture-shelf\.remove(?: \(after [^)]*\))? then its undo fixture-shelf\.restore must bring the object back paused [^\n]*\n {2}expected: [^\n]*\n {2}actual: [^\n]*"status":"active"/,
  },
  {
    invariant: 'undo',
    broken: 'an undo declared to bring the item back paused that changes another field too',
    tool: 'fixture-shelf.remove',
    flaws: { shelfRestore: 'body' },
    caught: /fixture-shelf\.remove(?: \(after [^)]*\))? then its undo fixture-shelf\.restore must bring the object back paused [^\n]*\n {2}expected: [^\n]*\n {2}actual: [^\n]*\(restored\)"[^\n]*"status":"paused"/,
  },
  {
    invariant: 'undo',
    broken: "an undo's undo declared to bring the item it made back paused that brings it back as made",
    tool: 'fixture-shelf.place',
    flaws: { shelfRestore: 'active' },
    caught: /undoing fixture-shelf\.remove must bring back what fixture-shelf\.place made, as declared [^\n]*\n {2}expected: [^\n]*"status":"paused"[^\n]*\n {2}actual: [^\n]*"status":"active"/,
  },
  {
    invariant: 'undo',
    broken: "an undo's undo declared to bring the item it made back paused that changes another field too",
    tool: 'fixture-shelf.place',
    flaws: { shelfRestore: 'body' },
    caught: /undoing fixture-shelf\.remove must bring back what fixture-shelf\.place made, as declared [^\n]*\n {2}expected: [^\n]*\n {2}actual: [^\n]*\(restored\)"[^\n]*"status":"paused"/,
  },
  {
    invariant: 'refusal',
    broken: 'a permission check that enforces reach but not the Role',
    tool: 'fixture.remove',
    options: { permissions: reachOnly },
    caught: /Role without delete in fixture\) over rest: expected the error forbidden/,
  },
  {
    invariant: 'refusal',
    broken: "a runtime that serves every page of the Brand's host on its Client portal host too",
    tool: 'fixture.page',
    options: { runtimeRegistry: portalServesAll },
    caught: /no token on the Client portal host \S+: expected the error unauthenticated/,
  },
  {
    invariant: 'refusal',
    broken: "a runtime that takes a signed-events tool's calls outside receive()",
    tool: 'fixture.events.receive',
    options: { runtimeRegistry: ingressThroughRun },
    caught: /principal kind the tool does not list\) over \w+: expected the error unauthenticated/,
  },
  {
    invariant: 'activity-log',
    broken: 'a tool whose change stands but whose sweep never logs it once the call and the runtime could not',
    tool: 'fixture-stands.make',
    flaws: { standingSwept: false },
    caught: /3 minutes on 0 entries hold a fixture-stand line, where what stands has exactly one/,
  },
  {
    invariant: 'first-save',
    broken: 'a settings tool that saves and logs its default on a first save, where nothing is saved',
    tool: 'fixture-settings.update',
    flaws: { firstSaveLogs: true },
    caught: /logged 1 changed lines: a first save of what already holds is kept/,
  },
  {
    invariant: 'first-save',
    broken: 'a settings tool that keeps every save, a change too',
    tool: 'fixture-settings.update',
    flaws: { keepsAll: true },
    caught: /one value off what fixture-settings.get reads there, logged no change: a first save of something new is stored/,
  },
  {
    invariant: 'contract-refusal',
    broken: 'a tool that refuses by contract whose handler answers',
    tool: 'fixture.refuse',
    options: { runtimeRegistry: refusalAnswers },
    caught: /expected the refusal by contract \(forbidden, naming the next step\), got .*internal/,
  },
  {
    invariant: 'refusal',
    broken: 'a sign-in seam that still answers on a host that was removed',
    tool: 'fixture.page',
    flaws: { removedHostsAnswer: true },
    caught: /no token on an app host of Harbor Digital that was removed \(\S+\): expected the error unauthenticated/,
  },
  {
    invariant: 'replay',
    broken: 'an operation store that never finds an earlier call',
    tool: 'fixture.add',
    options: { runtimeFault: 'forget-operations' },
    caught: /sent again with its operation id, must return the saved result/,
  },
  {
    invariant: 'charge',
    broken: 'a purchase that charges every purchase under one key',
    tool: 'fixture-charges.buy',
    flaws: { usageKey: 'constant' },
    caught: /which an earlier purchase .* already used, so the Wallet charges this one nothing/,
  },
  {
    invariant: 'text-input',
    broken: 'a tool that strips a NUL character instead of refusing it',
    tool: 'fixture.add',
    flaws: { nulStripped: true },
    caught: /with a NUL character in body must be invalid_input naming that field/,
  },
  {
    invariant: 'number-bounds',
    broken: 'a tool that fails inside at a value it declares it takes',
    tool: 'fixture.add',
    flaws: { bigPriority: true },
    caught: /priority = -?\d+, inside its declared bounds, failed inside/,
  },
  {
    invariant: 'boolean-input',
    broken: 'a read that takes a boolean as text',
    tool: 'fixture.get',
    flaws: { booleanAsText: true },
    caught: /with withBody = false must answer as the same call with a real boolean/,
  },
  {
    invariant: 'either-scope',
    broken: 'an either-scope read of an Account-level object by its id that does not declare it',
    tool: 'fixture.notes.get',
    flaws: { accountNotes: true },
    caught: /named an object made at Account scope .*: it must be refused or look missing/,
  },
  {
    invariant: 'compound',
    broken: "a permission check that lets through the actions a compound call takes",
    tool: 'fixture.empty',
    flaws: { compound: true },
    options: { permissions: ignoresTakenActions },
    caught: /fixture.empty succeeded for Kim, whose Role lacks delete in fixture/,
  },
  {
    invariant: 'unchanged-save',
    broken: 'a removal that moves an item already in the trash again',
    tool: 'fixture.remove',
    flaws: { touches: true },
    caught: /sent the values fixture.get shows a second time, logged [1-9]\d* changed lines/,
  },
  {
    invariant: 'unchanged-save',
    broken: 'a removal that refuses an item already in the trash',
    tool: 'fixture.remove',
    flaws: { refusesRepeat: true },
    caught: /sent the values fixture.get shows a second time, was refused: .*already in the trash/,
  },
  {
    invariant: 'unchanged-save',
    broken: 'a purge that refuses an item already purged',
    tool: 'fixture.purge',
    flaws: { refusesRepeat: true },
    caught: /fixture.purge, sent the same input a second time, was refused: .*already purged/,
  },
  {
    invariant: 'record-visibility',
    broken: 'a read that answers the Record of an item without asking whether the caller sees it',
    tool: 'fixture.links.get',
    flaws: { linkedRecords: true },
    caught: /fixture\.links\.get answered Kim, whose Role shows only the Records assigned to her, a Record she does not see: contact /,
  },
];

describe('each suite catches its broken variant', () => {
  it('has a broken variant for every invariant', () => {
    expect(new Set(VARIANTS.map((variant) => variant.invariant))).toEqual(new Set(INVARIANTS.map((rule) => rule.id)));
  });

  it('exercises the faulty priority even when optional fields would be absent in every sample', async () => {
    const h = await bootFixture({ bigPriority: true });
    await expect(checkTool(h, 'number-bounds', 'fixture.add', { seed: 17 })).rejects.toThrow(/priority = -?\d+, inside its declared bounds, failed inside/);
  });

  for (const variant of VARIANTS) {
    it(`${variant.invariant} catches ${variant.broken} (${variant.tool})`, async () => {
      const h = await bootFixture(variant.flaws, variant.options);
      const failure = await checkTool(h, variant.invariant, variant.tool).then(
        () => null,
        (error: unknown) => error,
      );
      expect(failure, `${variant.invariant} passed on ${variant.broken}`).toBeInstanceOf(Error);
      const reason = String((failure as Error & { cause?: unknown }).cause ?? failure);
      expect(reason).toMatch(variant.caught);
    });
  }
});
