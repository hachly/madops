// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { isDeepStrictEqual } from 'node:util';
import { provisionBrandHost, retireBrandHost } from '@mados/identity';
import { allows, builtInRole } from '@mados/roles';
import { newId } from '@mados/shared';
import { ROLE_ACTIONS, UNAUTHENTICATED, answersAsMissing, canonicalJson, type AnyTool, type PrincipalKind, type RunsAs } from '@mados/tools';
import fc from 'fast-check';
import type { Harness, Session } from '../boot.ts';
import { restDriver, type Driver, type Outcome } from '../drivers.ts';
import { examplesOf, inputArbitrary, optionalReferenceFields, outputFields, referenceFields, referenceListFields, requiredInputFields } from './arbitrary.ts';
import { fieldsFor, listOf, optionalMakers, undoTool, type Maker, type ToolPlan } from './plan.ts';
import { CheckFailure, describe, exampleInputs, must, mustEqual, normalise, operatorsOwn, type Observation, type Probe, type Scope, type Snapshot } from './probe.ts';

export interface CheckOptions {
  runs: number;
  seed?: number;
}

export interface CheckContext {
  h: Harness;
  probe: Probe;
  plan: ToolPlan;
  options: CheckOptions;
}

type Input = Record<string, unknown>;

export async function property<T>(ctx: CheckContext, arbitrary: fc.Arbitrary<T>, body: (value: T) => Promise<void>): Promise<void> {
  await fc.assert(fc.asyncProperty(arbitrary, body), {
    numRuns: ctx.options.runs,
    ...(ctx.options.seed === undefined ? {} : { seed: ctx.options.seed }),
    endOnFailure: true,
    includeErrorInReport: true,
  });
}

export async function examplesIfNone<T>(succeeded: () => number, ctx: CheckContext, body: (example: Input) => Promise<T>): Promise<void> {
  for (const otherwise of [false, true]) {
    if (succeeded() > 0) return;
    for (const example of examplesOf(ctx.plan.tool)) {
      const input = await ctx.probe.example(ctx.plan, example);
      if (otherwise) setOtherwiseFirst.add(input);
      await body(input);
    }
  }
}

const setOtherwiseFirst = new WeakSet<Input>();

export function withReferences(raw: Input, plan: ToolPlan, object: Input | null): Input {
  if (!object) {
    const next = placeFilled.get(raw)?.shift();
    if (next) placeFilledLast.set(raw, next);
    const filled = next ?? placeFilledLast.get(raw);
    return filled ? { ...raw, ...filled } : raw;
  }
  const named = [...plan.references, ...plan.referenceLists];
  const references = fieldsFor(named, object);
  if (!references) throw new CheckFailure(`${plan.producer?.name ?? plan.filer?.name ?? 'the producer'}'s output lacks ${named.join(', ')}`);
  const version = 'version' in plan.tool.input.shape && typeof object['version'] === 'number' ? { version: object['version'] } : {};
  const confirm = 'confirmName' in plan.tool.input.shape && typeof object['name'] === 'string' ? { confirmName: object['name'] } : {};
  return { ...raw, ...references, ...version, ...confirm, ...(exampleFilled.get(raw)?.get(object) ?? {}) };
}

const exampleFilled = new WeakMap<Input, WeakMap<Input, Input>>();
const placeFilled = new WeakMap<Input, Input[]>();
const placeFilledLast = new WeakMap<Input, Input>();

export function withFreshReferences(input: Input, plan: ToolPlan): Input {
  const made = (field: string) => plan.makers[field]?.kind !== 'account';
  return {
    ...input,
    ...Object.fromEntries(plan.references.filter(made).map((field) => [field, newId()])),
    ...Object.fromEntries(plan.referenceLists.filter(made).map((field) => [field, [newId()]])),
  };
}

function statePrefixes(plan: ToolPlan, depth: 1 | 2): string[][] {
  if (plan.stateChangers.length === 0) return [[]];
  const names = plan.stateChangers.map((tool) => tool.name);
  const singles = names.map((name) => [name]);
  const pairs = depth === 2 ? names.flatMap((first) => names.map((second) => [first, second])) : [];
  return [[], ...singles, ...pairs].slice(0, MAX_STATES);
}

const MAX_STATES = 13;

export async function arrange(probe: Probe, plan: ToolPlan, prefix: readonly string[], raw: Input = {}): Promise<Input | null> {
  const object = await arrangeObject(probe, plan, prefix, raw, exampleInputs.has(raw));
  if (object && exampleInputs.has(raw) && probe.h.exampleFills[plan.tool.name]) {
    const filled = await probe.exampleFill(plan, withReferences(raw, plan, object));
    const byObject = exampleFilled.get(raw) ?? new WeakMap<Input, Input>();
    byObject.set(object, filled);
    exampleFilled.set(raw, byObject);
  } else if (!object && exampleInputs.has(raw) && probe.h.exampleFills[plan.tool.name]) {
    const filled = await probe.exampleFill(plan, raw);
    placeFilled.set(raw, [...(placeFilled.get(raw) ?? []), filled]);
  }
  if (setOtherwiseFirst.has(raw)) await setOtherwise(probe, plan, object, raw);
  return object;
}

async function arrangeObject(probe: Probe, plan: ToolPlan, prefix: readonly string[], raw: Input, fromExample: boolean): Promise<Input | null> {
  let object: Input;
  if (plan.producer) object = await probe.produce(plan, fromExample);
  else if (Object.keys(plan.makers).length > 0) object = await probe.make(plan, new Map(), fromExample);
  else if (plan.filer) return probe.file(plan);
  else return probe.setUp(plan);
  for (const name of prefix) {
    const step = probe.h.registry.get(name);
    if (!step) throw new CheckFailure(`no tool ${name}`);
    const shared = Object.fromEntries(Object.entries(raw).filter(([key]) => key in step.input.shape));
    const lists = Object.fromEntries(referenceListFields(step).flatMap((field) => (field in object ? [] : Object.entries(object).filter(([key]) => listOf(key) === field).map(([, value]) => [field, [value]]))));
    const references = fieldsFor([...referenceFields(step), ...referenceListFields(step)], { ...object, ...lists });
    const examples = new Set(examplesOf(step));
    let missing: Input | undefined;
    for (const other of [...fc.sample(inputArbitrary(step), STEP_TRIES - 2), ...examples].slice(0, STEP_TRIES)) {
      const input = { ...other, ...shared, ...references };
      const filled = examples.has(other) && probe.h.exampleFills[step.name] ? await probe.exampleFill(plan, input, step.name).catch(() => ({})) : {};
      const attempt = { ...input, ...filled };
      if (missing && isDeepStrictEqual(missing, attempt)) continue;
      const outcome = await probe.owner(plan).driver('rest').call(step.name, attempt);
      missing = !outcome.ok && outcome.error.code === 'not_found' && probe.h.stableMissingSteps.has(step.name) ? attempt : undefined;
      if (outcome.ok && (await probe.recordsChange(outcome))) break;
    }
  }
  return object;
}

const STEP_TRIES = 6;

const OTHERWISE_TRIES = 12;

function settles(tool: AnyTool, input: Input): string {
  const parsed = tool.input.safeParse(input);
  const asSets = (value: unknown): unknown => {
    if (Array.isArray(value)) return [...new Set(value.map((item) => canonicalJson(asSets(item))))].sort();
    if (value !== null && typeof value === 'object') return Object.fromEntries(Object.entries(value).map(([key, item]) => [key, asSets(item)]));
    return value;
  };
  return canonicalJson(asSets(parsed.success ? parsed.data : input));
}

async function setOtherwise(probe: Probe, plan: ToolPlan, object: Input | null, raw: Input): Promise<void> {
  const { tool } = plan;
  if (tool.actionClass === 'read' || (object === null && (plan.returns !== null || outputFields(tool).includes('id')))) return;
  const target = settles(tool, withReferences(raw, plan, object));
  const others = [...examplesOf(tool), ...fc.sample(inputArbitrary(tool), OTHERWISE_TRIES)];
  let tries = 0;
  for (const other of others) {
    const input = withReferences(other, plan, object);
    if (settles(tool, input) === target) continue;
    if ((await probe.owner(plan).driver('rest').call(tool.name, input)).ok || ++tries >= OTHERWISE_TRIES) return;
  }
}

const prefixText = (prefix: readonly string[]) => (prefix.length ? ` (after ${prefix.join(', ')})` : '');

export function withoutApproval(outcome: Outcome): Outcome {
  if (outcome.ok || outcome.error.code !== 'approval_required' || !outcome.error.approval) return outcome;
  const { approval, ...error } = outcome.error;
  return { ...outcome, error: { ...error, message: error.message.replaceAll(approval.id, '<approval>') } };
}

const UUID = /[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}/gi;

function sentIds(input: unknown): Set<string> {
  const ids = new Set<string>();
  for (const match of JSON.stringify(input ?? null).matchAll(UUID)) ids.add(match[0].toLowerCase());
  return ids;
}

export function withSentIdsHidden(outcome: Outcome, input: unknown): Outcome {
  if (outcome.ok) return outcome;
  const ids = sentIds(input);
  if (ids.size === 0) return outcome;
  const text = JSON.stringify(outcome.error).replace(UUID, (id) => (ids.has(id.toLowerCase()) ? '<id>' : id));
  return { ...outcome, error: JSON.parse(text) as typeof outcome.error };
}

function expectCode(outcome: Outcome, code: string, what: string): void {
  must(!outcome.ok && outcome.error.code === code, `${what}: expected the error ${code}, got ${describe(outcome)}`);
}

export async function isolation(ctx: CheckContext): Promise<void> {
  const { h, probe, plan } = ctx;
  const name = plan.tool.name;
  const sub = plan.place === 'sub-account';
  const sensitive = plan.tool.sensitive !== false;
  const own = probe.owner(plan).driver('rest');
  let objects = 0;
  let told = 0;
  let controlled = true;
  const run = async (raw: Input): Promise<void> => {
    const object = await arrange(probe, plan, []);
    const input = withReferences(raw, plan, object);
    const scope = probe.scope(plan);
    if (object) objects++;
    const tells = object !== null && (!controlled || plan.tool.actionClass !== 'read' || (await own.call(name, input)).ok);
    if (tells) told++;
    const before = await probe.snapshot(scope, object ? [object] : [], plan);

    const outsideReach: Session[] = sub ? [h.as('Lee', { subAccount: 'Acme' }), h.as('Owner of Juniper', { subAccount: 'Acme' })] : [];
    for (const who of outsideReach) {
      for (const driver of who.drivers) expectCode(await driver.call(name, input), 'not_found', `${who.label} over ${driver.surface}`);
    }

    if (object && tells) {
      const elsewhere: Session[] = [
        ...(sub ? [h.as('Lee', { subAccount: 'Birch' }), h.assistant('Lee', { subAccount: 'Birch' })] : []),
        h.as('Owner of Juniper', { subAccount: sub ? 'Juniper' : null }),
        h.assistant('Owner of Juniper', { subAccount: sub ? 'Juniper' : null }),
        ...(sensitive && sub && !allows(builtInRole('user'), plan.tool.permission.module, plan.tool.permission.action)
          ? [h.as('Owner of Harbor', { subAccount: 'Birch' })]
          : []),
      ];
      for (const who of elsewhere) {
        for (const driver of who.drivers) {
          const actual = await driver.call(name, input);
          const fresh = withFreshReferences(input, plan);
          const missing = await driver.call(name, fresh);
          if (!missing.ok) {
            mustEqual(
              withSentIdsHidden(withoutApproval(actual), input),
              withSentIdsHidden(withoutApproval(missing), fresh),
              `${who.label} over ${driver.surface} named Acme's object: it must look exactly like a missing one`,
            );
          }
        }
      }
    }

    const otherAccount = h.as('Owner of Juniper', { subAccount: sub ? 'Acme' : null, brand: 'Harbor Digital' });
    for (const driver of otherAccount.drivers) {
      expectCode(await driver.call(name, input), 'unauthenticated', `Owner of Juniper's token on Harbor's host over ${driver.surface}`);
    }

    mustEqual(await probe.snapshot(scope, object ? [object] : [], plan), before, `calls from outside ${sub ? 'Acme' : 'Harbor'} changed it`);
  };
  await property(ctx, inputArbitrary(plan.tool), run);
  if (objects > 0) await examplesIfNone(() => told, ctx, run);
  if (objects > 0 && told === 0) {
    controlled = false;
    await property(ctx, inputArbitrary(plan.tool), run);
  }
}

export interface EntryRow {
  id: string;
  sub_account_id: string | null;
  principal_kind: string;
  principal_id: string;
  on_behalf_of: string | null;
  action: string;
  action_class: string;
  reason: string | null;
}

function calledTools(reason: string | null): string[] {
  return /^Called (.+)\.$/.exec(reason ?? '')?.[1]?.split(', ') ?? [];
}

const CLASS_ORDER: readonly string[] = ['reversible', 'compensatable', 'irreversible'];

export function loggedClass(h: Harness, tool: AnyTool, reason: string | null): string {
  const parts = new Set<string>();
  const include = (names: readonly string[] | undefined): void => {
    for (const name of names ?? []) {
      if (parts.has(name)) continue;
      parts.add(name);
      include(h.registry.get(name)?.includes);
    }
  };
  include(tool.includes);
  let furthest: string = tool.actionClass;
  for (const name of calledTools(reason)) {
    const part = parts.has(name) ? h.registry.get(name) : undefined;
    if (part === undefined || part.actionClass === 'read' || ('none' in part.undo && (part.undo.leaves?.length ?? 0) > 0)) continue;
    if (CLASS_ORDER.indexOf(part.actionClass) > CLASS_ORDER.indexOf(furthest)) furthest = part.actionClass;
  }
  return furthest;
}

export async function linesOf(h: Harness, accountId: string, entryId: string): Promise<number> {
  const { rows } = await h.pools.admin.query<{ n: string }>(
    'SELECT count(*) AS n FROM activity_log_lines WHERE account_id = $1 AND entry_id = $2 AND before IS DISTINCT FROM after',
    [accountId, entryId],
  );
  return Number(rows[0]?.n ?? 0);
}

async function recordedChange(h: Harness, accountId: string, added: readonly EntryRow[]): Promise<boolean> {
  for (const entry of added) if ((await linesOf(h, accountId, entry.id)) > 0) return true;
  return false;
}

async function sameAs(probe: Probe, plan: ToolPlan, scope: Scope, object: Input | null): Promise<unknown> {
  const seen = await probe.observe(plan, object ?? {});
  if (seen) return seen;
  const snapshot = await probe.snapshot(scope, [], plan);
  return Object.fromEntries(Object.entries(snapshot.rows).filter(([table]) => !/"(activity_log|outbox)[a-z_]*"$/.test(table)));
}

async function standingEntries(h: Harness, accountId: string, kind: string): Promise<Set<string>> {
  const { rows } = await h.pools.admin.query<{ id: string }>('SELECT DISTINCT entry_id AS id FROM activity_log_lines WHERE account_id = $1 AND record_kind = $2', [accountId, kind]);
  return new Set(rows.map((row) => row.id));
}

const tableKey = (name: string): string => {
  const [schema, table] = name.includes('.') ? (name.split('.') as [string, string]) : ['public', name];
  return `"${schema}"."${table}"`;
};

const WALLET_REFUSED_ACTION = 'wallet.refused';

async function linesIn(h: Harness, accountId: string, ids: readonly string[]): Promise<number> {
  const { rows } = await h.pools.admin.query<{ n: number }>('SELECT count(*)::int AS n FROM activity_log_lines WHERE account_id = $1 AND entry_id = ANY($2::uuid[])', [accountId, ids]);
  return rows[0]?.n ?? 0;
}

export async function entries(h: Harness, accountId: string): Promise<EntryRow[]> {
  const { rows } = await h.pools.admin.query<EntryRow>(
    `SELECT id, sub_account_id, principal_kind, principal_id, on_behalf_of, action, action_class, reason FROM activity_log WHERE account_id = $1`,
    [accountId],
  );
  return rows;
}

async function namesWork(h: Harness, accountId: string, entryId: string, work: string, names: RunsAs['names']): Promise<boolean> {
  const identifier = /^[a-z_][a-z0-9_]*$/;
  if (names !== undefined) must(identifier.test(names.table) && identifier.test(names.column), `runsAs.names reads ${names.table}.${names.column}, which are not a table's and a column's names`);
  const through =
    names === undefined ? '' : ` OR (l.record_kind = $4 AND EXISTS (SELECT 1 FROM "${names.table}" t WHERE t.account_id = l.account_id AND t.id = l.record_id AND t."${names.column}"::text = $3))`;
  const { rows } = await h.pools.admin.query(
    `SELECT 1 FROM activity_log_lines l WHERE l.account_id = $1 AND l.entry_id = $2 AND (l.record_id::text = $3${through}) LIMIT 1`,
    names === undefined ? [accountId, entryId, work] : [accountId, entryId, work, names.kind],
  );
  return rows.length > 0;
}

async function workLinksBack(h: Harness, runsAs: RunsAs, data: unknown, own: EntryRow | undefined, theirs: readonly EntryRow[], accountId: string, what: string): Promise<number> {
  const work = data !== null && typeof data === 'object' ? (data as Input)[runsAs.work] : undefined;
  must(typeof work === 'string' && work !== '', `${what} declares the id of the work it starts at ${runsAs.work} in its answer (runsAs), but answered ${describe(work)} there`);
  must(
    own !== undefined && (await namesWork(h, accountId, own.id, work, undefined)),
    `${what}'s own Activity log entry has no line for the work it answered (${runsAs.work} ${work}), so its work's entries link back to nothing of the call's`,
  );
  for (const entry of theirs) {
    const through = runsAs.names === undefined ? '' : ` nor a ${runsAs.names.kind} line whose ${runsAs.names.table}.${runsAs.names.column} is it`;
    must(
      await namesWork(h, accountId, entry.id, work, runsAs.names),
      `${what}: an Activity log entry its work wrote as ${runsAs.principal} (${entry.action}) has no line for the work ${work}${through}, so it does not link back to the call`,
    );
  }
  return theirs.length;
}

export async function activityLog(ctx: CheckContext): Promise<void> {
  const { h, probe, plan } = ctx;
  const tool = plan.tool;
  const called = (entry: EntryRow): boolean => entry.action !== tool.name && (tool.calls === 'any' || (tool.calls ?? []).includes(entry.action));
  const { runsAs } = tool;
  const theirs = (entry: EntryRow): boolean => runsAs !== undefined && entry.principal_kind === runsAs.principal;
  let worked = 0;
  const caller = probe.caller(plan);
  const owner = caller.driver('rest');
  const accountId = probe.harbor.id;
  let succeeded = 0;
  const run = async (raw: Input) => {
    for (const prefix of statePrefixes(plan, 1)) {
      const object = await arrange(probe, plan, prefix, raw);
      const input = withReferences(raw, plan, object);
      const scope = probe.scope(plan);
      const unchanged = tool.actionClass === 'read' ? null : await sameAs(probe, plan, scope, object);
      const seen = new Set((await entries(h, accountId)).map((entry) => entry.id));
      const outcome = await owner.call(tool.name, input);
      const all = (await entries(h, accountId)).filter((entry) => !seen.has(entry.id) && entry.principal_kind !== 'provider');
      const added = all.filter((entry) => !called(entry) && !theirs(entry));

      if (tool.actionClass === 'read') {
        const logged = caller.principal.kind === 'operator' && outcome.ok ? 1 : 0;
        must(
          all.length === logged && all.every((entry) => entry.action === tool.name && entry.principal_kind === 'operator' && entry.principal_id === caller.principal.id),
          `${tool.name} is a read, but it wrote ${all.length} Activity log entries${logged ? " (an Operator's read leaves one, of the read)" : ''}`,
        );
        succeeded++;
        continue;
      }
      if (!outcome.ok) {
        must(outcome.error.code !== 'internal', `${tool.name}${prefixText(prefix)} failed inside: ${describe(outcome)}`);
        const walletRefused = outcome.error.code === 'quota_exceeded' ? all.filter((entry) => entry.action === WALLET_REFUSED_ACTION) : [];
        const lined = walletRefused.length === 0 ? 0 : await linesIn(h, accountId, walletRefused.map((entry) => entry.id));
        must(
          all.length === walletRefused.length && walletRefused.length <= 1 && lined === 0,
          `${tool.name}${prefixText(prefix)} was refused (${outcome.error.code}) but wrote ${all.length} Activity log entries${walletRefused.length > 0 ? ` (${walletRefused.length} the Wallet's refusal, with ${lined} lines)` : ''}`,
        );
        continue;
      }
      succeeded++;
      if (added.length <= 1 && unchanged && !(await recordedChange(h, accountId, all))) {
        const now = await sameAs(probe, plan, scope, object);
        if (isDeepStrictEqual(now, unchanged)) continue;
        must(
          added.length === 1,
          `${tool.name}${prefixText(prefix)} succeeded for ${caller.label} but left ${added.length} Activity log entries; a write leaves exactly one`,
        );
        mustEqual(now, unchanged, `${tool.name}${prefixText(prefix)} succeeded and changed something, but its Activity log entry records no change`);
      }
      must(
        added.length === 1,
        `${tool.name}${prefixText(prefix)} succeeded for ${caller.label} but left ${added.length} Activity log entries; a write leaves exactly one`,
      );
      const [entry] = added;
      mustEqual(
        entry && {
          action: entry.action,
          actionClass: entry.action_class,
          principal: [entry.principal_kind, entry.principal_id],
          subAccountId: entry.sub_account_id,
        },
        {
          action: tool.name,
          actionClass: loggedClass(h, tool, entry?.reason ?? null),
          principal: [caller.principal.kind, caller.principal.id],
          subAccountId: operatorsOwn(tool) ? null : probe.placeId(plan),
        },
        `${tool.name}'s Activity log entry must name the tool, its action class (or a part's it ran that is further from reversible), the caller and the place`,
      );
      if (runsAs !== undefined) worked += await workLinksBack(h, runsAs, outcome.data, entry, all.filter(theirs), accountId, `${tool.name}${prefixText(prefix)}`);
      const events = await h.pools.admin.query<{ n: string }>(
        'SELECT count(*) AS n FROM outbox_events WHERE account_id = $1 AND activity_id = $2',
        [accountId, entry?.id],
      );
      must(Number(events.rows[0]?.n ?? 0) > 0, `${tool.name}'s Activity log entry has no outbox event`);
      for (const value of declaredSecrets(tool, outcome.data)) {
        const { rows: found } = await h.pools.admin.query<{ kind: string }>(
          `SELECT record_kind AS kind FROM activity_log_lines WHERE account_id = $1 AND entry_id = $2
             AND strpos(coalesce(before::text, '') || coalesce(after::text, ''), $3) > 0 LIMIT 1`,
          [accountId, entry?.id, value],
        );
        must(
          found.length === 0,
          `${tool.name}'s Activity log line (${found[0]?.kind ?? ''}) holds a value its answer declares secret or a bearer value: declare the stored field in activity_secret_fields`,
        );
      }
      const existing = await probe.existingTables(tool);
      const missingTables = tool.tables.filter((table) => !existing.includes(table));
      must(missingTables.length === 0, `${tool.name} declares tables no migration creates: ${missingTables.join(', ')}`);

      const second = await arrange(probe, plan, prefix, raw);
      const secondInput = withReferences(raw, plan, second);
      const before = await probe.snapshot(scope, second ? [second] : [], plan);
      const stands = tool.stands;
      const standingBefore = stands ? await standingEntries(h, accountId, stands.kind) : null;
      const operationId = `e2e-${newId()}`;
      await h.failActivityLog(accountId);
      let failed: Outcome;
      try {
        failed = await owner.call(tool.name, secondInput, stands ? { operationId } : undefined);
      } finally {
        await h.clearFaults();
      }
      const ownChange = (snapshot: Snapshot): Snapshot => ({ ...snapshot, rows: Object.fromEntries(Object.entries(snapshot.rows).filter(([table]) => table !== '"public"."tool_attempts"')) });
      if (failed.ok) {
        mustEqual(
          ownChange(await probe.snapshot(scope, second ? [second] : [], plan)),
          ownChange(before),
          `${tool.name}${prefixText(prefix)} succeeded although its Activity log entry could not be written`,
        );
        continue;
      }
      if (stands && standingBefore) {
        const keeps = new Set(stands.keeps.map(tableKey));
        const others = (snapshot: Snapshot) => ({ ...ownChange(snapshot), objects: [], rows: Object.fromEntries(Object.entries(ownChange(snapshot).rows).filter(([table]) => !keeps.has(table))) });
        const afterFault = await probe.snapshot(scope, second ? [second] : [], plan);
        mustEqual(
          others(afterFault),
          others(before),
          `${tool.name}${prefixText(prefix)}: its Activity log entry failed, and it changed more than the tables its stands keeps (${stands.keeps.join(', ')})`,
        );
        const stood = [...keeps].some((table) => (afterFault.rows[table] ?? 0) !== (before.rows[table] ?? 0));
        await h.clock.advance(3 * 60_000);
        const logged = [...(await standingEntries(h, accountId, stands.kind))].filter((id) => !standingBefore.has(id));
        must(
          logged.length === (stood ? 1 : 0),
          `${tool.name}${prefixText(prefix)}: its Activity log entry failed, and 3 minutes on ${logged.length} entries hold a ${stands.kind} line, where ${stood ? 'what stands has exactly one' : 'nothing of it stood, so none'}`,
        );
        if (!stood) continue;
        const seenRetry = new Set((await entries(h, accountId)).map((entry) => entry.id));
        const retried = await owner.call(tool.name, secondInput, { operationId });
        const more = (await entries(h, accountId)).filter((entry) => !seenRetry.has(entry.id) && entry.principal_kind !== 'provider' && !called(entry));
        must(!(!retried.ok && retried.error.code === 'internal'), `${tool.name}${prefixText(prefix)}: sent again with the same operation id after its entry was logged, it failed inside: ${describe(retried)}`);
        must(more.length === 0, `${tool.name}${prefixText(prefix)}: sent again with the same operation id after its entry was logged, it wrote ${more.length} more entries`);
        continue;
      }
      mustEqual(
        ownChange(await probe.snapshot(scope, second ? [second] : [], plan)),
        ownChange(before),
        `${tool.name}${prefixText(prefix)}: its Activity log entry failed, but its change was kept, so the change and its entry are not one transaction`,
      );
    }
  };
  await property(ctx, inputArbitrary(tool), run);
  await examplesIfNone(() => (runsAs === undefined ? succeeded : Math.min(succeeded, worked)), ctx, run);
  must(succeeded > 0, neverSucceeded(tool, ctx));
  must(
    runsAs === undefined || worked > 0,
    `${tool.name} declares that its work runs as ${runsAs?.principal ?? ''} (runsAs), but in ${succeeded} successes its work wrote no Activity log entry as ${runsAs?.principal ?? ''}`,
  );
}

function declaredSecrets(tool: AnyTool, data: unknown): string[] {
  const paths = [...(tool.shownOnce ?? []), ...(tool.notShownOnce ?? []), ...(tool.bearer?.paths ?? [])];
  const out = new Set<string>();
  const walk = (value: unknown, path: readonly string[]): void => {
    if (Array.isArray(value)) {
      for (const item of value) walk(item, path);
      return;
    }
    if (path.length === 0) {
      if (typeof value === 'string' && value.length >= 8) out.add(value);
      else if (value !== null && typeof value === 'object') for (const inner of Object.values(value)) walk(inner, []);
      return;
    }
    if (value === null || typeof value !== 'object') return;
    const [head, ...rest] = path;
    if (head !== undefined && Object.hasOwn(value, head)) walk((value as Record<string, unknown>)[head], rest);
  };
  for (const path of paths) walk(data, path.split('.'));
  return [...out];
}

function neverSucceeded(tool: AnyTool, ctx: CheckContext): string {
  return `${tool.name} never succeeded for ${ctx.probe.caller(ctx.plan).label}, from any state, in ${ctx.options.runs} random inputs`;
}

async function onlyRetainedUsage(h: Harness, accountId: string, entry: EntryRow): Promise<boolean> {
  const retained = new Set<string>();
  for (const name of [entry.action, ...calledTools(entry.reason)]) {
    const undo = h.registry.get(name)?.undo;
    if (undo && 'none' in undo) for (const kind of undo.leaves ?? []) retained.add(kind);
  }
  if (!retained.size) return false;
  const { rows } = await h.pools.admin.query<{ record_kind: string }>(
    'SELECT DISTINCT record_kind FROM activity_log_lines WHERE account_id = $1 AND entry_id = $2 AND before IS DISTINCT FROM after',
    [accountId, entry.id],
  );
  return rows.length > 0 && rows.every(row => retained.has(row.record_kind));
}

export const UNDO_RESETS: Readonly<Record<string, { why: string; resets: (object: Input) => boolean; reset: Input }>> = {
  'phone-numbers.release': {
    why: "An undone release buys the number back from the carrier under a new id, and the carrier carries nothing it tied to the old id across a buy-back (resetCarrierState): the number comes back in no A2P campaign, with no business name on calls, and its emergency address a draft to save again. Only one of ours the carrier bills (bought or ported in) is bought back; one on the Sub-account's own carrier account comes back as it was.",
    resets: (number) => number['source'] === 'bought' || number['source'] === 'ported',
    reset: { campaignId: null, displayName: null, emergencyAddress: { status: 'draft', rejectionReason: null } },
  },
};

function withReset(seen: Observation, id: string, rule: (typeof UNDO_RESETS)[string]): { seen: Observation; found: number } {
  let found = 0;
  const merged = (object: Input): Input =>
    Object.fromEntries(Object.entries(object).map(([key, value]) => {
      if (!(key in rule.reset)) return [key, value];
      const set = rule.reset[key];
      if (set === null || typeof set !== 'object' || Array.isArray(set)) return [key, set];
      return [key, value !== null && typeof value === 'object' && !Array.isArray(value) ? { ...(value as Input), ...(set as Input) } : value];
    }));
  const walk = (value: unknown): unknown => {
    if (Array.isArray(value)) return value.map(walk);
    if (value === null || typeof value !== 'object') return value;
    const object = value as Input;
    if (object['id'] === id) {
      found++;
      return rule.resets(object) ? merged(object) : object;
    }
    return Object.fromEntries(Object.entries(object).map(([key, inner]) => [key, walk(inner)]));
  };
  return { seen: { ...seen, data: walk(seen.data) }, found };
}

export async function undoRoundTrip(ctx: CheckContext): Promise<void> {
  const { h, probe, plan } = ctx;
  const { tool, undo } = plan;
  must(undo !== null, `${tool.name} names an undo tool that is not registered`);
  const paused = 'tool' in tool.undo ? tool.undo.restoresPaused : undefined;
  const remade = 'tool' in tool.undo ? tool.undo.remadeAs : undefined;
  const { observer } = plan;
  must(
    observer.reader !== null || observer.records !== null || observer.tables.length > 0,
    `${tool.name} is reversible, but nothing shows its object before and after: no read tool of ${plan.group} and no tables`,
  );
  const owner = operatorsOwn(tool) ? h.as('Owner of Harbor', { subAccount: null }).driver('rest') : probe.owner(plan).driver('rest');
  const caller = probe.caller(plan).driver('rest');
  const accountId = probe.harbor.id;
  const readState = h.undoStateReaders[tool.name];
  const read = async (object: Input): Promise<Observation | null> => {
    const seen = await probe.observe(plan, object);
    if (!readState || !seen) return seen;
    return { ...seen, data: { visible: seen.data, stored: await readState(probe.caller(plan)) } };
  };
  const observe = async (object: Input): Promise<Observation> => {
    const seen = await read(object);
    must(seen !== null, `${plan.reader?.name ?? 'the reader'} cannot read the object ${describe(object)}`);
    return seen;
  };
  const activityUndo = undoTool(h.registry);
  const undoInputOf = (from: AnyTool, to: AnyTool, outcome: Extract<Outcome, { ok: true }>, added: readonly EntryRow[]): Input => {
    const input = to === activityUndo ? null : fieldsFor(requiredInputFields(to), outcome.data as Input);
    if (input !== null) return input;
    const [field] = requiredInputFields(to);
    must(
      requiredInputFields(to).length === 1 && field !== undefined && to === activityUndo,
      `${to.name}, the undo of ${from.name}, needs ${requiredInputFields(to).join(', ')}, but ${from.name} returns only ${outputFields(from).join(', ')}`,
    );
    const entryId = outcome.operation?.entryId;
    must(entryId !== undefined, `${from.name} recorded a change but did not answer with its Activity log entry (operation.entryId)`);
    must(
      added.some((entry) => entry.id === entryId),
      `${from.name} answered with the Activity log entry ${entryId}, which is not the entry its call wrote (${added.map((entry) => entry.id).join(', ')})`,
    );
    return { [field]: entryId };
  };
  let succeeded = 0;
  const run = async (raw: Input) => {
    for (const prefix of statePrefixes(plan, 2)) {
      const object = await arrange(probe, plan, prefix, raw);
      const input = withReferences(raw, plan, object);
      const before = object ? await observe(object) : null;
      const ahead = before ?? (await read({}));
      const seen = new Set((await entries(h, accountId)).map((entry) => entry.id));
      const done = await caller.call(tool.name, input);
      if (!done.ok) continue;
      const result = done.data as Input;
      const made = object ?? (plan.returns === null ? result : (result[plan.returns] as Input | null | undefined));
      if (made === null) {
        succeeded++;
        const added = (await entries(h, accountId)).filter((entry) => !seen.has(entry.id));
        must(!(await recordedChange(h, accountId, added)), `${tool.name}${prefixText(prefix)} answered ${plan.returns}: null, making nothing, but recorded a change`);
        continue;
      }
      const target = made ?? result;
      const seenAfter = await observe(target);
      const added = (await entries(h, accountId)).filter((entry) => !seen.has(entry.id));
      if (!(await recordedChange(h, accountId, added))) {
        succeeded++;
        if (ahead) mustEqual(seenAfter, ahead, `${tool.name}${prefixText(prefix)} changed the object but recorded no change, so its undo cannot put it back`);
        continue;
      }
      const declared = tool.tables.filter((table) => table !== 'activity_log' && !table.startsWith('outbox'));
      const unread = before === null && declared.length > 0 && !seenAfter.found;
      const look = async (): Promise<Observation> => (unread ? { found: true, data: await probe.rows(plan, declared, false) } : observe(target));
      const after = unread ? await look() : seenAfter;
      const own = added.find((entry) => entry.id === done.operation?.entryId) ?? added.find((entry) => entry.action === tool.name);
      const usageOnly = own?.action_class === 'reversible' && undo === activityUndo
        && await onlyRetainedUsage(h, accountId, own)
        && !(await recordedChange(h, accountId, added.filter(entry => entry.id !== own.id)));
      if (own && (own.action_class !== 'reversible' || usageOnly)) {
        if (usageOnly) {
          if (ahead) mustEqual(seenAfter, ahead, `${tool.name} logged only retained usage but changed its object`);
          succeeded++;
        }
        const refused = await owner.call(undo.name, undoInputOf(tool, undo, done, added));
        expectCode(refused, 'invalid_input', `${undo.name} of ${tool.name}${prefixText(prefix)}, logged ${own.action_class}`);
        mustEqual(await look(), after, `${undo.name} was refused for ${tool.name}${prefixText(prefix)}, logged ${own.action_class}, but changed it`);
        continue;
      }
      succeeded++;
      const undoSeen = new Set((await entries(h, accountId)).map((entry) => entry.id));
      const undone = await owner.call(undo.name, undoInputOf(tool, undo, done, added));
      must(undone.ok, `${undo.name}, the undo of ${tool.name}${prefixText(prefix)}, failed: ${describe(undone)}`);
      const back = await look();
      if (before && paused !== undefined) {
        must(before.found && before.data !== null && typeof before.data === 'object', `${tool.name}${prefixText(prefix)} declares that its undo brings the object back paused, but the object read before it is ${describe(before)}`);
        mustEqual(
          back,
          { ...before, data: { ...(before.data as Input), ...(normalise(paused) as Input) } },
          `${tool.name}${prefixText(prefix)} then its undo ${undo.name} must bring the object back paused (${describe(paused)}) with every other field as it was`,
        );
        continue;
      }
      if (before) {
        const resets = UNDO_RESETS[tool.name];
        if (resets !== undefined) {
          const id = target['id'];
          must(typeof id === 'string', `${tool.name}${prefixText(prefix)} is in UNDO_RESETS, but the object it acted on has no id: ${describe(target)}`);
          const expected = withReset(before, id, resets);
          must(expected.found === 1, `${tool.name}${prefixText(prefix)} is in UNDO_RESETS, but ${plan.reader?.name ?? 'the reader'} shows the object it acted on ${expected.found} times`);
          mustEqual(back, expected.seen, `${tool.name}${prefixText(prefix)} then its undo ${undo.name} must leave the object as it was but for what it resets (${describe(resets.reset)}): ${resets.why}`);
          continue;
        }
        mustEqual(back, before, `${tool.name}${prefixText(prefix)} then its undo ${undo.name} must leave the object as it was`);
        continue;
      }
      if (readState) mustEqual(back, ahead, `${tool.name} then its undo ${undo.name} must restore the visible and stored settings`);
      must(!isDeepStrictEqual(back, after), `${undo.name} changed nothing after ${tool.name}`);
      const redo = 'tool' in undo.undo ? h.registry.get(undo.undo.tool) : undefined;
      if (!redo) continue;
      const undoAdded = (await entries(h, accountId)).filter((entry) => !undoSeen.has(entry.id));
      const redone = await owner.call(redo.name, undoInputOf(undo, redo, undone, undoAdded));
      must(redone.ok, `${redo.name}, the undo of ${undo.name}, failed: ${describe(redone)}`);
      if (remade === undefined) {
        mustEqual(await look(), after, `undoing ${undo.name} must bring back what ${tool.name} made`);
        continue;
      }
      const madeId = target['id'];
      must(typeof madeId === 'string', `${tool.name}${prefixText(prefix)} declares undo.remadeAs, but its answer names no id of what it made: ${describe(target)}`);
      const expected = withFieldsOn(after, madeId, normalise(remade) as Input);
      must(expected.found === 1, `${tool.name}${prefixText(prefix)} declares undo.remadeAs, but ${plan.reader?.name ?? 'the reader'} shows the object it made ${expected.found} times`);
      mustEqual(await look(), expected.seen, `undoing ${undo.name} must bring back what ${tool.name} made, as declared (${describe(remade)}), with every other field as it made it`);
    }
  };
  await property(ctx, inputArbitrary(tool), run);
  await examplesIfNone(() => succeeded, ctx, run);
  must(succeeded > 0, neverSucceeded(tool, ctx));
}

function withFieldsOn(seen: Observation, id: string, fields: Input): { seen: Observation; found: number } {
  let found = 0;
  const walk = (value: unknown): unknown => {
    if (Array.isArray(value)) return value.map(walk);
    if (value === null || typeof value !== 'object') return value;
    const object = value as Input;
    if (object['id'] === id) {
      found++;
      return { ...object, ...fields };
    }
    return Object.fromEntries(Object.entries(object).map(([key, inner]) => [key, walk(inner)]));
  };
  return { seen: { ...seen, data: walk(seen.data) }, found };
}

export async function nestedOnly(ctx: CheckContext): Promise<void> {
  const { h, probe, plan } = ctx;
  const { tool } = plan;
  const place = plan.place === 'sub-account' ? 'Acme' : null;
  await property(ctx, inputArbitrary(tool), async (raw) => {
    const object = await arrange(probe, plan, []);
    const input = withReferences(raw, plan, object);
    const scope = probe.scope(plan, true);
    const before = await probe.snapshot(scope, object ? [object] : [], plan);
    for (const driver of h.as('Owner of Harbor', { subAccount: place }).drivers) {
      expectCode(await driver.call(tool.name, input), 'not_found', `${tool.name} called on its own, outside ${(tool.nestedIn ?? []).join(', ')}, over ${driver.surface}`);
    }
    mustEqual(await probe.snapshot(scope, object ? [object] : [], plan), before, `${tool.name} called on its own changed something`);
  });
}

export async function contractRefusal(ctx: CheckContext): Promise<void> {
  const { h, probe, plan } = ctx;
  const { tool } = plan;
  const code = tool.refusesByContract?.code;
  must(code !== undefined, `${tool.name} declares no refusal by contract`);
  const place = plan.place === 'sub-account' ? 'Acme' : null;
  const drivers: Driver[] = [...h.as('Owner of Harbor', { subAccount: place }).drivers];
  if (tool.principals.includes('connected-assistant')) drivers.push(h.assistant('Owner of Harbor', { subAccount: place }).driver('mcp'));
  const run = async (raw: Input) => {
    const object = await arrange(probe, plan, []);
    const input = withReferences(raw, plan, object);
    const scope = probe.scope(plan, true);
    const before = await probe.snapshot(scope, object ? [object] : [], plan);
    const seen = new Set((await entries(h, probe.harbor.id)).map((entry) => entry.id));
    for (const driver of drivers) {
      const out = await driver.call(tool.name, input);
      if (out.ok) throw new CheckFailure(`${tool.name} refuses every call by contract, but answered over ${driver.surface}: ${describe(out)}`);
      must(
        out.error.code === code && typeof out.error.next === 'string' && out.error.next.length > 0,
        `${tool.name} over ${driver.surface}: expected the refusal by contract (${code}, naming the next step), got ${describe(out)}`,
      );
    }
    mustEqual(await probe.snapshot(scope, object ? [object] : [], plan), before, `${tool.name} was refused by contract but changed something`);
    const logged = (await entries(h, probe.harbor.id)).filter((entry) => !seen.has(entry.id) && entry.action === tool.name);
    must(logged.length === 0, `${tool.name} was refused by contract but wrote ${logged.length} Activity log entries`);
  };
  await property(ctx, inputArbitrary(tool), run);
  await examplesIfNone(() => 0, ctx, run);
}

export async function refusal(ctx: CheckContext): Promise<void> {
  const { h, probe, plan } = ctx;
  const { tool } = plan;
  const { module, action } = tool.permission;
  const place = plan.place === 'sub-account' ? 'Acme' : null;
  const others = h.registry.tools.map((t) => t.name).filter((name) => name !== tool.name);
  const anyRole = tool.anyRole === true;
  const role = anyRole ? await roleAllowingNothing(h, place) : await roleWithout(h, place, module, action);
  const ran: AnyRoleRan = { user: 0, agent: 0 };
  const hostPage = tool.visitor?.host === true;
  const portalHost = hostPage ? (await h.portal('Harbor Digital')).host : null;
  const stray = hostPage ? await strayHosts(h) : [];
  await property(ctx, inputArbitrary(tool), async (raw) => {
    const object = await arrange(probe, plan, []);
    const input = withReferences(raw, plan, object);
    const scope = probe.scope(plan, true);
    for (const name of ['Kim', 'Sam', 'Owner of Harbor']) await h.as(name, { subAccount: place }).driver('rest').call('session.get', {});
    const before = await probe.snapshot(scope, object ? [object] : [], plan);
    const forbidden = async (who: Session, why: string, kind: PrincipalKind = 'user') => {
      const code = tool.ingress !== undefined ? 'unauthenticated' : answersAsMissing(tool, kind) ? 'unknown_tool' : 'forbidden';
      for (const driver of who.drivers) expectCode(await driver.call(tool.name, input), code, `${who.label} (${why}) over ${driver.surface}`);
    };

    const marks = tool as { callerOwn?: true; listsPlaces?: true };
    const userRoleless = marks.callerOwn === true;
    const agentRoleless = userRoleless || marks.listsPlaces === true;
    if (anyRole) {
      await withNoRole(h, 'Kim', async () => {
        if (tool.principals.includes('user')) await forbidden(h.as('Kim', { subAccount: place }), 'no Role where the call acts');
        if (tool.principals.includes('connected-assistant')) await forbidden(h.assistant('Kim', { subAccount: place }), 'acting for a User with no Role where the call acts');
      });
      if (place !== null && !tool.principals.includes('member')) await forbidden(h.member(place, newId()), 'a Member of the Client portal, a principal kind the tool does not list', 'member');
      if (object !== null) {
        await giveRole(h, place, 'Kim', { roleId: role });
        try {
          for (const { who } of anyRoleCallers(h, tool, place)) await refusedRead(tool, who, input, `on a Role that allows nothing, naming ${describeReferences(plan, input)}`);
        } finally {
          await restoreRole(h, place, 'Kim');
        }
      }
    } else if (!userRoleless) {
      await giveRole(h, place, 'Kim', { roleId: role });
      try {
        if (tool.principals.includes('user')) await forbidden(h.as('Kim', { subAccount: place }), `Role without ${action} in ${module}`);
        if (!agentRoleless && tool.principals.includes('connected-assistant')) {
          await forbidden(h.assistant('Kim', { subAccount: place }), `acting for a User whose Role lacks ${action} in ${module}`);
        }
      } finally {
        await restoreRole(h, place, 'Kim');
      }
    }
    if (tool.principals.includes('connected-assistant')) {
      await forbidden(h.assistant('Owner of Harbor', { subAccount: place, tools: others }), 'Grant without this tool');
      await forbidden(h.assistant('Owner of Harbor', { subAccount: place, revoked: true }), 'revoked Grant');
      await forbidden(h.assistant('Owner of Harbor', { subAccount: place, expiresAt: new Date(Date.now() - 60_000) }), 'expired Grant');
    } else {
      await forbidden(h.assistant('Owner of Harbor', { subAccount: place }), 'principal kind the tool does not list', 'connected-assistant');
    }
    if (!tool.principals.includes('user')) await forbidden(h.as('Owner of Harbor', { subAccount: place }), 'principal kind the tool does not list');
    else if (!anyRole && !userRoleless && !allows(builtInRole('user'), module, action)) await forbidden(h.as('Sam', { subAccount: place }), 'built-in User Role');
    const nobody = h.anonymous('Harbor Digital', place);
    const tokenless = withoutVisitorToken(tool, input);
    for (const driver of nobody.drivers) {
      if (hostPage && driver.surface !== 'mcp') continue;
      expectCode(await driver.call(tool.name, tokenless), answersAsMissing(tool, null) && driver.surface !== 'mcp' ? 'unknown_tool' : 'unauthenticated', `no token over ${driver.surface}`);
    }
    if (portalHost !== null && tool.visitor?.portalHost !== true) {
      const onPortal = restDriver({ registry: h.registry, client: h.client, fetch: h.fetch, host: portalHost, subAccountId: null, token: () => Promise.resolve(null) });
      expectCode(await onPortal.call(tool.name, tokenless), 'unauthenticated', `no token on the Client portal host ${portalHost}`);
    }
    for (const { host, what } of stray) {
      const there = restDriver({ registry: h.registry, client: h.client, fetch: h.fetch, host, subAccountId: null, token: () => Promise.resolve(null) });
      expectCode(await there.call(tool.name, tokenless), 'unauthenticated', `no token on ${what} (${host})`);
    }

    mustEqual(await probe.snapshot(scope, object ? [object] : [], plan), before, `refused calls to ${tool.name} changed something`);

    if (anyRole && object === null && namesNoObject(input)) await anyRoleRuns(h, tool, place, role, input, ran);

    if (hostPage) {
      const portalDrivers =
        portalHost !== null && tool.visitor?.portalHost === true ? [restDriver({ registry: h.registry, client: h.client, fetch: h.fetch, host: portalHost, subAccountId: null, token: () => Promise.resolve(null) })] : [];
      for (const driver of [...nobody.drivers.filter((d) => d.surface !== 'mcp'), ...portalDrivers]) {
        const out = await driver.call(tool.name, tokenless);
        const seamRefused = !out.ok && out.error.code === UNAUTHENTICATED.code && out.error.message === UNAUTHENTICATED.message;
        const where = portalDrivers.includes(driver) ? `the Client portal host ${portalHost ?? ''}` : `Harbor's app host over ${driver.surface}`;
        must(out.ok || !(seamRefused || ['forbidden', 'internal'].includes(out.error.code)), `no token on ${where}, a public host page: expected it to run as the host's visitor, got ${describe(out)}`);
      }
    }
  });
  if (anyRole) {
    await anyRoleRanOnce(ctx, place, role, ran);
    await anyRoleReads(ctx, place, role);
  }
}

interface AnyRoleRan {
  user: number;
  agent: number;
}

const REFUSED_FOR_RIGHT = ['forbidden', 'not_found', 'unauthenticated'];

function anyRoleCallers(h: Harness, tool: AnyTool, place: string | null): { who: Session; kind: keyof AnyRoleRan }[] {
  const callers: { who: Session; kind: keyof AnyRoleRan }[] = [];
  if (tool.principals.includes('user')) callers.push({ who: h.as('Kim', { subAccount: place }), kind: 'user' });
  if (tool.principals.includes('connected-assistant')) callers.push({ who: h.assistant('Kim', { subAccount: place }), kind: 'agent' });
  return callers;
}

async function refusedRead(tool: AnyTool, who: Session, input: Input, why: string): Promise<void> {
  for (const driver of who.drivers) {
    const out = await driver.call(tool.name, input);
    must(!out.ok && ['forbidden', 'not_found'].includes(out.error.code), `${who.label} (${why}) over ${driver.surface}: an object read by reference is read by its own right, so expected forbidden or not_found, got ${describe(out)}`);
  }
}

function describeReferences(plan: ToolPlan, input: Input): string {
  return [...plan.references, ...plan.referenceLists].map((field) => `${field} ${JSON.stringify(input[field])}`).join(', ');
}

async function anyRoleRuns(h: Harness, tool: AnyTool, place: string | null, role: string, input: Input, ran: AnyRoleRan): Promise<void> {
  await giveRole(h, place, 'Kim', { roleId: role });
  try {
    for (const { who, kind } of anyRoleCallers(h, tool, place)) {
      for (const driver of who.drivers) {
        const out = await driver.call(tool.name, input);
        must(out.ok || !REFUSED_FOR_RIGHT.includes(out.error.code), `${who.label} on a Role that allows nothing, over ${driver.surface}: a tool any Role takes runs for any Role, but got ${describe(out)}`);
        if (out.ok) ran[kind]++;
      }
    }
  } finally {
    await restoreRole(h, place, 'Kim');
  }
}

const AN_ID = /^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/i;

function namesNoObject(input: Input): boolean {
  const id = (value: unknown) => typeof value === 'string' && AN_ID.test(value);
  return !Object.values(input).some((value) => id(value) || (Array.isArray(value) && value.some(id)));
}

function examplesNamingNothing(tool: AnyTool): Input[] {
  return examplesOf(tool).filter(namesNoObject);
}

async function anyRoleRanOnce(ctx: CheckContext, place: string | null, role: string, ran: AnyRoleRan): Promise<void> {
  const { h, plan } = ctx;
  const { tool } = plan;
  must(
    plan.references.length + plan.referenceLists.length === 0,
    `${tool.name} is taken by any Role (anyRole) but names an object in every call (${[...plan.references, ...plan.referenceLists].join(', ')}), so the refusal check cannot show it runs for a Role that allows nothing: extend anyRoleRanOnce in tests/src/invariants/checks.ts`,
  );
  const callers = anyRoleCallers(h, tool, place).map(({ kind }) => kind);
  for (const example of examplesNamingNothing(tool)) {
    if (callers.every((kind) => ran[kind] > 0)) break;
    await anyRoleRuns(h, tool, place, role, example, ran);
  }
  for (const kind of callers) {
    must(ran[kind] > 0, `${tool.name} is taken by any Role (anyRole), but no call by ${kind === 'user' ? 'Kim' : 'an agent acting for Kim'} on a Role that allows nothing succeeded, over any random input or example naming no object`);
  }
}

async function anyRoleReads(ctx: CheckContext, place: string | null, role: string): Promise<void> {
  const { h, probe, plan } = ctx;
  const { tool } = plan;
  const fields = optionalReferenceFields(tool);
  const makers: Record<string, Maker> = { ...optionalMakers(probe.catalog, tool), ...plan.optional };
  const plain = examplesNamingNothing(tool)[0];
  for (const field of fields) {
    const maker = makers[field];
    must(maker !== undefined, `${tool.name} is taken by any Role (anyRole) and reads ${field} by reference, but nothing makes one, so the refusal check cannot show a Role that may not read it is refused: declare a maker for it`);
    if (maker === undefined) continue;
    const named = examplesOf(tool).find((example) => field in example);
    const source = named ?? plain;
    must(source !== undefined, `${tool.name} has no example to name ${field} in`);
    if (source === undefined) continue;
    const base = Object.fromEntries(Object.entries(source).filter(([key]) => key === field || !fields.includes(key)));
    const input = { ...base, [field]: await probe.makeOne(plan, maker, new Map(), field, true) };
    const scope = probe.scope(plan, true);
    const before = await probe.snapshot(scope, [], plan);
    await giveRole(h, place, 'Kim', { roleId: role });
    try {
      for (const { who } of anyRoleCallers(h, tool, place)) await refusedRead(tool, who, input, `on a Role that allows nothing, naming ${field} ${String(input[field])}`);
    } finally {
      await restoreRole(h, place, 'Kim');
    }
    mustEqual(await probe.snapshot(scope, [], plan), before, `${tool.name} naming ${field}, refused to a Role that may not read it, changed something`);
    const owner = await h.as('Owner of Harbor', { subAccount: place }).driver('rest').call(tool.name, input);
    must(owner.ok, `guard: ${tool.name} naming ${field} ${String(input[field])} answers Owner of Harbor, who may read it, so its refusal above is the object's own read; got ${describe(owner)}`);
  }
}

async function roleAllowingNothing(h: Harness, place: string | null): Promise<string> {
  let made = rolesMade.get(h);
  if (!made) {
    made = new Map<string, string>();
    rolesMade.set(h, made);
  }
  const key = `${place ?? ''}/nothing`;
  const found = made.get(key);
  if (found) return found;
  const role = await h.roles.create(await h.tenant('Owner of Harbor', place), { name: 'Allows nothing', rights: {} });
  if (role.id === null) throw new CheckFailure('a custom Role came back without an id');
  made.set(key, role.id);
  return role.id;
}

async function withNoRole<T>(h: Harness, user: string, fn: () => Promise<T>): Promise<T> {
  const id = h.world.user(user).id;
  await h.roles.unassign(await h.tenant('Owner of Harbor', null), id);
  try {
    return await fn();
  } finally {
    await h.roles.assign(await h.tenant('Owner of Harbor', null), id, { builtIn: 'user' });
  }
}

interface StrayHost {
  host: string;
  what: string;
}

const strayHostsOf = new WeakMap<Harness, Promise<StrayHost[]>>();

function strayHosts(h: Harness): Promise<StrayHost[]> {
  let made = strayHostsOf.get(h);
  if (!made) {
    made = makeStrayHosts(h);
    strayHostsOf.set(h, made);
  }
  return made;
}

async function makeStrayHosts(h: Harness): Promise<StrayHost[]> {
  const brand = h.world.brand('Harbor Digital');
  const tag = newId().replace(/-/g, '').slice(-12);
  const hosts: StrayHost[] = [];
  for (const kind of ['portal', 'app'] as const) {
    const host = `removed-${kind}-${tag}.harbor-digital.example`;
    const clients = kind === 'portal' ? [{ surface: 'portal' as const, clientId: `${host}-portal`, audience: `${host}-members` }] : [{ surface: 'web' as const, clientId: `${host}-web`, audience: `${host}-staff` }];
    await provisionBrandHost(h.pools.migrator, { accountId: brand.accountId, brandId: brand.id, host, kind, clients });
    if (!(await retireBrandHost(h.pools.migrator, { accountId: brand.accountId, brandId: brand.id, host }))) throw new Error(`the ${kind} host ${host} was not removed`);
    hosts.push({ host, what: `${kind === 'app' ? 'an app' : 'a portal'} host of Harbor Digital that was removed` });
  }
  if (['sites.projects.create', 'sites.domains.add', 'sites.domains.verify'].every((name) => h.registry.get(name))) {
    const owner = h.as('Owner of Harbor', { subAccount: 'Acme' }).driver('rest');
    const answer = <T>(outcome: Outcome, what: string): T => {
      if (!outcome.ok) throw new Error(`${what}, for the refusal check's Sites domain: ${describe(outcome)}`);
      return outcome.data as T;
    };
    const host = `www.stray-${tag}.example`;
    const site = answer<{ id: string }>(await owner.call('sites.projects.create', { type: 'website', name: `Stray ${tag}` }), 'making a site');
    const added = answer<{ id: string; records: { type: string; host: string; value: string }[] }>(await owner.call('sites.domains.add', { projectId: site.id, host }), `connecting ${host}`);
    h.fakes.dns.publish(added.records);
    const verified = answer<{ status: string }>(await owner.call('sites.domains.verify', { id: added.id }), `verifying ${host}`);
    if (verified.status !== 'verified') throw new Error(`${host} did not verify for the refusal check's Sites domain: ${JSON.stringify(verified)}`);
    hosts.push({ host, what: "a domain verified for a site of Acme's" });
  }
  return hosts;
}

function withoutVisitorToken(tool: AnyTool, input: Record<string, unknown>): Record<string, unknown> {
  const entry = tool.visitor;
  if (!entry) return input;
  const tokenOf = (value: Record<string, unknown>) => {
    try {
      const token = entry.token(value);
      return token === null || token.value === undefined ? null : JSON.stringify(token);
    } catch {
      return null;
    }
  };
  const omit = (value: Record<string, unknown>, field: string) => Object.fromEntries(Object.entries(value).filter(([key]) => key !== field));
  let out = { ...input };
  for (let token = tokenOf(out); token !== null; token = tokenOf(out)) {
    const field = Object.keys(out).find((key) => tokenOf(omit(out, key)) !== token);
    if (field === undefined) break;
    out = omit(out, field);
  }
  return out;
}

const rolesMade = new WeakMap<Harness, Map<string, string>>();

export async function roleWithout(h: Harness, place: string | null, module: string, action: string): Promise<string> {
  let made = rolesMade.get(h);
  if (!made) {
    made = new Map<string, string>();
    rolesMade.set(h, made);
  }
  const key = `${place ?? ''}/${module}/${action}`;
  const found = made.get(key);
  if (found) return found;
  const owner = await h.tenant('Owner of Harbor', place);
  const role = await h.roles.create(owner, { name: `Without ${action} in ${module}`, rights: { [module]: ROLE_ACTIONS.filter((a) => a !== action) } });
  if (role.id === null) throw new CheckFailure('a custom Role came back without an id');
  made.set(key, role.id);
  return role.id;
}

export async function giveRole(h: Harness, place: string | null, user: string, ref: { roleId: string } | { builtIn: 'user' }): Promise<void> {
  await h.roles.assign(await h.tenant('Owner of Harbor', place), h.world.user(user).id, ref);
}

export async function restoreRole(h: Harness, place: string | null, user: string): Promise<void> {
  const owner = await h.tenant('Owner of Harbor', place);
  if (place === null) await h.roles.assign(owner, h.world.user(user).id, { builtIn: 'user' });
  else await h.roles.unassign(owner, h.world.user(user).id);
}

async function approvalsIn(h: Harness, accountId: string): Promise<number> {
  const { rows } = await h.pools.admin.query<{ n: string }>('SELECT count(*) AS n FROM approvals WHERE account_id = $1', [accountId]);
  return Number(rows[0]?.n ?? 0);
}

export async function replay(ctx: CheckContext): Promise<void> {
  const { h, probe, plan } = ctx;
  const { tool } = plan;
  const place = plan.place === 'sub-account' ? 'Acme' : null;
  const owner = probe.caller(plan);
  const drivers: Driver[] = [...new Set([owner.driver('rest'), owner.driver('cli')])];
  if (tool.principals.includes('connected-assistant')) drivers.push(h.assistant('Owner of Harbor', { subAccount: place }).driver('mcp'));
  const admin = tool.principals.includes('user') ? h.as(place ? `${place} Admin` : 'Admin of Harbor', { subAccount: place }) : null;
  const scope = probe.scope(plan);
  let succeeded = 0;
  const turns = ctx.options.runs >= drivers.length;
  let runs = 0;
  const run = async ([raw, rawOther]: [Input, Input], everySurface = !turns) => {
    const r = runs++;
    for (const [s, prefix] of statePrefixes(plan, 1).entries()) {
      const surfaces = everySurface ? drivers : drivers.filter((_, d) => d === (r + s) % drivers.length);
      const objects = await Promise.all(surfaces.map(() => arrange(probe, plan, prefix, raw)));
      const [adminObject, lostObject] = await Promise.all([admin ? arrange(probe, plan, prefix, raw) : Promise.resolve(null), arrange(probe, plan, prefix, raw)]);
      for (const [index, driver] of surfaces.entries()) {
        const object = objects[index] ?? null;
        const input = withReferences(raw, plan, object);
        let other = withReferences(rawOther, plan, object);
        if (canonicalJson(other) === canonicalJson(input)) other = withFreshReferences(other, plan);
        const operationId = `e2e-${newId()}`;
        const what = `${tool.name}${prefixText(prefix)} over ${driver.surface}`;
        const first = await driver.call(tool.name, input, { operationId });
        if (!first.ok) {
          must(first.error.code !== 'internal', `${what} failed inside: ${describe(first)}`);
          continue;
        }
        succeeded++;
        const target = object ?? (first.data as Input);
        const afterFirst = await probe.snapshot(scope, [target], plan);
        const second = await driver.call(tool.name, input, { operationId });
        must(second.ok, `${what}, sent again with its operation id, failed: ${describe(second)}`);
        mustEqual(second.data, first.data, `${what}, sent again with its operation id, must return the saved result`);
        if (driver.surface !== 'cli') must(second.operation?.replayed === true, `${what}: the replay is not marked replayed`);
        mustEqual(await probe.snapshot(scope, [target], plan), afterFirst, `${what} acted again on a replay`);
        if (canonicalJson(other) !== canonicalJson(input)) {
          const filed = await approvalsIn(h, probe.harbor.id);
          expectCode(await driver.call(tool.name, other, { operationId }), 'operation_conflict', `${what}, same operation id with other input`);
          mustEqual(await probe.snapshot(scope, [target], plan), afterFirst, `${what} acted on a conflicting operation id`);
          must((await approvalsIn(h, probe.harbor.id)) === filed, `${what}, same operation id with other input, filed an approval request`);
        }
      }

      if (admin) {
        const input = withReferences(raw, plan, adminObject);
        const operationId = `e2e-${newId()}`;
        const first = await owner.driver('rest').call(tool.name, input, { operationId });
        if (first.ok) {
          const theirs = await admin.driver('rest').call(tool.name, input, { operationId });
          const leaked = theirs.ok ? theirs.operation?.replayed === true : ['operation_conflict', 'operation_in_progress'].includes(theirs.error.code);
          must(!leaked, `${admin.label} reused ${owner.label}'s operation id for ${tool.name} and got that operation: ${describe(theirs)}`);
        }
      }
      const lost = await owner.driver('rest').call(tool.name, withReferences(raw, plan, lostObject), { loseFirstReply: true });
      if (lost.ok) {
        must(
          lost.operation?.replayed === true,
          `after a lost reply, the generated client's retry of ${tool.name}${prefixText(prefix)} acted again instead of getting the saved result`,
        );
      }
    }
  };
  await property(ctx, fc.tuple(inputArbitrary(tool), inputArbitrary(tool)), run);
  await examplesIfNone(() => succeeded, ctx, (example) => run([example, fc.sample(inputArbitrary(tool), 1)[0] ?? example], true));
  must(succeeded > 0, neverSucceeded(tool, ctx));
}

const WALLET_USAGE = 'wallet.usage';
const USAGE_EVENTS = ['usage.recorded', 'usage.tokens.recorded'];
const LANDS_WITHIN_MS = 15_000;

interface UsageEventRow {
  event_id: string;
  sub_account_id: string | null;
  data: { key?: string; item?: string; quantity?: number };
}

async function usageOf(h: Harness, accountId: string, entryIds: readonly string[]): Promise<UsageEventRow[]> {
  const { rows } = await h.pools.admin.query<UsageEventRow>(
    `SELECT event_id, sub_account_id, data FROM outbox_events WHERE account_id = $1 AND activity_id = ANY ($2::uuid[]) AND kind = 'business' AND event_type = ANY ($3::text[])`,
    [accountId, entryIds, USAGE_EVENTS],
  );
  return rows;
}

async function walletFor(
  h: Harness,
  subAccountId: string | null,
  key: string,
): Promise<{ usage: { item: string; quantity: string; outcome: string }[]; lines: string; deferred: string; held: string }> {
  const usage = await h.pools.admin.query<{ item: string; quantity: string; outcome: string }>(
    'SELECT item, quantity::text AS quantity, outcome FROM wallet.usage_event WHERE sub_account_id = $1 AND op_id = $2',
    [subAccountId, key],
  );
  const lines = await h.pools.admin.query<{ n: string; total: string }>(
    'SELECT count(*)::text AS n, coalesce(sum(amount), 0)::text AS total FROM wallet.line WHERE sub_account_id = $1 AND op_id = $2',
    [subAccountId, key],
  );
  const deferred = await h.pools.admin.query<{ total: string }>(
    `SELECT coalesce(sum(d.slice_amount), 0)::text AS total FROM wallet.deferred_charge d
       JOIN wallet.usage_event u ON u.id = d.usage_event_id WHERE u.sub_account_id = $1 AND u.op_id = $2`,
    [subAccountId, key],
  );
  const held = await h.pools.admin.query<{ n: string; total: string }>(
    `SELECT count(*)::text AS n, coalesce(sum(slice_amount), 0)::text AS total FROM wallet.reservation WHERE sub_account_id = $1 AND op_id = $2 AND state IN ('held', 'unknown')`,
    [subAccountId, key],
  );
  return {
    usage: usage.rows,
    lines: `${lines.rows[0]?.n ?? '0'} lines, ${lines.rows[0]?.total ?? '0'}`,
    deferred: deferred.rows[0]?.total ?? '0',
    held: `${held.rows[0]?.n ?? '0'} open reservations, ${held.rows[0]?.total ?? '0'}`,
  };
}

async function landed(h: Harness, eventId: string): Promise<boolean> {
  const until = Date.now() + LANDS_WITHIN_MS;
  for (;;) {
    const { rows } = await h.pools.admin.query('SELECT 1 FROM outbox_receipts WHERE consumer = $1 AND event_id = $2', [WALLET_USAGE, eventId]);
    if (rows.length > 0) return true;
    if (Date.now() > until) return false;
    await new Promise((resolve) => setTimeout(resolve, 50));
  }
}

export async function charge(ctx: CheckContext): Promise<void> {
  const { h, probe, plan } = ctx;
  const { tool } = plan;
  const owner = probe.owner(plan).driver('rest');
  const accountId = probe.harbor.id;
  const keys = new Map<string, string>();
  const run = async (raw: Input) => {
    for (const prefix of statePrefixes(plan, 1)) {
      const object = await arrange(probe, plan, prefix, raw);
      const input = withReferences(raw, plan, object);
      const operationId = `e2e-${newId()}`;
      const what = `${tool.name}${prefixText(prefix)}`;
      const seen = new Set((await entries(h, accountId)).map((entry) => entry.id));
      const first = await owner.call(tool.name, input, { operationId });
      if (!first.ok) continue;
      const added = (await entries(h, accountId)).filter((entry) => !seen.has(entry.id)).map((entry) => entry.id);
      const events = await usageOf(h, accountId, added);
      const again = await owner.call(tool.name, input, { operationId });
      must(again.ok, `${what}, sent again with its operation id, failed: ${describe(again)}`);
      const afterReplay = (await entries(h, accountId)).filter((entry) => !seen.has(entry.id)).map((entry) => entry.id);
      mustEqual((await usageOf(h, accountId, afterReplay)).length, events.length, `${what} raised more usage on a replay`);
      for (const event of events) {
        const key = event.data.key ?? '';
        const place = `${event.sub_account_id ?? ''}:${key}`;
        const earlier = keys.get(place);
        must(earlier === undefined, `${what} raised usage under the key ${key}, which an earlier purchase (${earlier ?? ''}) already used, so the Wallet charges this one nothing`);
        keys.set(place, `${what}, operation ${operationId}`);
        must(await landed(h, event.event_id), `${what} raised usage ${key} (${event.data.item ?? '?'}) that the Wallet did not apply within ${LANDS_WITHIN_MS / 1000} s`);
        const held = await walletFor(h, event.sub_account_id, key);
        must(held.usage.length === 1, `${what}: usage ${key} left ${held.usage.length} usage events in the Wallet; it must leave exactly one`);
        const [usage] = held.usage;
        mustEqual(
          usage && { item: usage.item, quantity: Number(usage.quantity) },
          { item: event.data.item, quantity: event.data.quantity },
          `${what}: the Wallet's usage event must be for the item and quantity raised`,
        );
        if ((event.data.quantity ?? 0) > 0) {
          must(held.lines !== '0 lines, 0' || held.deferred !== '0', `${what}: usage ${key} was applied but moved no money (${usage?.outcome ?? '?'})`);
        }
        must(held.held.startsWith('0 '), `${what}: usage ${key} was applied but left ${held.held} under its key`);
        await h.pools.admin.query('DELETE FROM outbox_receipts WHERE consumer = $1 AND event_id = $2', [WALLET_USAGE, event.event_id]);
        must(await landed(h, event.event_id), `${what}: the Wallet did not apply usage ${key} again after a redelivery`);
        mustEqual(await walletFor(h, event.sub_account_id, key), held, `${what}: a redelivery of usage ${key} charged again`);
      }
    }
  };
  await property(ctx, inputArbitrary(tool), run);
  await examplesIfNone(() => keys.size, ctx, run);
}
