// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { newId } from '@mados/shared';
import type { AnyTool } from '@mados/tools';
import { arrange, examplesIfNone, property, withFreshReferences, withReferences, withSentIdsHidden, withoutApproval, type CheckContext } from './checks.ts';
import { examplesOf, inputArbitrary, optionalReferenceFields, referenceFields, referenceListFields } from './arbitrary.ts';
import type { Maker, ToolPlan } from './plan.ts';
import { CheckFailure, describe, madeIn, mustEqual } from './probe.ts';
import type { Outcome } from '../drivers.ts';

type Input = Record<string, unknown>;

const PLACE_FIELDS = ['subAccountId', 'subAccountIds', 'accountId'] as const;

export const namesSomethingAtEitherScope = (tool: AnyTool): boolean =>
  tool.scope === 'either' &&
  tool.principals.includes('user') &&
  (referenceFields(tool).length + referenceListFields(tool).length + optionalReferenceFields(tool).length > 0 || PLACE_FIELDS.some((field) => field in tool.input.shape));

const madeAtAccount = (maker: Maker | undefined): boolean => maker !== undefined && maker.kind !== 'user' && maker.kind !== 'account' && madeIn(maker, 'account') === 'account';

function refusedOrMissing(actual: Outcome, actualInput: unknown, missing: Outcome, missingInput: unknown, what: string): void {
  if (!actual.ok && actual.error.code === 'forbidden') return;
  mustEqual(withSentIdsHidden(withoutApproval(actual), actualInput), withSentIdsHidden(withoutApproval(missing), missingInput), what);
}

export async function eitherScope(ctx: CheckContext): Promise<void> {
  const { h, probe, plan } = ctx;
  const { tool } = plan;
  const acme = h.as('Owner of Harbor', { subAccount: 'Acme' });
  const atAccount: ToolPlan = { ...plan, place: 'account' };
  const own = h.world.subAccount('Acme').id;
  const birch = h.world.subAccount('Birch').id;
  const juniper = h.world.account('Juniper').id;
  const shared = new Set<string>(tool.accountShared ?? []);
  const harbor = h.as('Owner of Harbor', { subAccount: null }).driver('rest');
  let accountObjects = 0;
  let told = 0;
  let controlled = true;
  const run = async (raw: Input): Promise<void> => {
    const places: [string, unknown, unknown][] = [
      ['subAccountId', birch, newId()],
      ['subAccountIds', [birch], [newId()]],
      ['accountId', juniper, newId()],
    ];
    for (const [field, other, fresh] of places) {
      if (!(field in tool.input.shape)) continue;
      for (const driver of acme.drivers) {
        const input = { ...raw, [field]: other };
        const missing = { ...raw, [field]: fresh };
        const absent = await driver.call(tool.name, missing);
        if (absent.ok) continue;
        refusedOrMissing(await driver.call(tool.name, input), input, absent, missing, `${tool.name} from Acme over ${driver.surface} with ${field} naming another place must be refused or look missing`);
      }
    }
    for (const example of examplesOf(tool)) {
      const named = Object.entries(plan.optional).filter(([field, maker]) => !shared.has(field) && typeof example[field] === 'string' && madeAtAccount(maker)).map(([field]) => field);
      if (named.length === 0) continue;
      let input: Input;
      try {
        input = await probe.example(atAccount, example);
      } catch (error) {
        if (error instanceof CheckFailure) continue;
        throw error;
      }
      const elsewhere = named.filter((field) => input[field] !== own);
      if (elsewhere.length === 0) continue;
      const fresh = { ...input, ...Object.fromEntries(elsewhere.map((field) => [field, newId()])) };
      for (const driver of acme.drivers) {
        const missing = await driver.call(tool.name, fresh);
        if (missing.ok) continue;
        refusedOrMissing(await driver.call(tool.name, input), input, missing, fresh, `${tool.name} from Acme over ${driver.surface} named ${elsewhere.join(', ')} of an object made at Account scope: it must be refused or look missing`);
      }
    }
    const references = [...referenceFields(tool), ...referenceListFields(tool)];
    if (references.length === 0) return;
    if (references.every((field) => shared.has(field))) return;
    if (plan.producer?.scope === 'sub-account') return;
    if (!plan.producer && !plan.filer && !Object.values(plan.makers).some(madeAtAccount)) return;
    let object: Input | null;
    try {
      object = await arrange(probe, atAccount, [], raw);
    } catch (error) {
      if (error instanceof CheckFailure) return;
      throw error;
    }
    if (!object) return;
    const input = withReferences(raw, plan, object);
    accountObjects++;
    if (controlled && tool.actionClass === 'read' && !(await harbor.call(tool.name, input)).ok) return;
    told++;
    const fresh = withFreshReferences(input, plan);
    for (const driver of acme.drivers) {
      const missing = await driver.call(tool.name, fresh);
      if (missing.ok) continue;
      const actual = await driver.call(tool.name, input);
      refusedOrMissing(actual, input, missing, fresh, `${tool.name} from Acme over ${driver.surface} named an object made at Account scope (${describe(object)}): it must be refused or look missing`);
    }
  };
  await property(ctx, inputArbitrary(tool), run);
  if (accountObjects > 0) await examplesIfNone(() => told, ctx, run);
  if (accountObjects > 0 && told === 0) {
    controlled = false;
    await property(ctx, inputArbitrary(tool), run);
  }
}
