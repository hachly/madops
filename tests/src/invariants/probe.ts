// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { createHash } from 'node:crypto';
import { isDeepStrictEqual } from 'node:util';
import { OPERATOR_OWN_MODULES, isSensitive, type AnyTool } from '@mados/tools';
import fc from 'fast-check';
import type { Harness, Session } from '../boot.ts';
import type { Outcome } from '../drivers.ts';
import { examplesOf, inputArbitrary, knownRecords, knownUsers, referenceListFields, requiredInputFields } from './arbitrary.ts';
import { catalog, fieldsFor, placeReader, recordProducer, undoTool, valueAt, type Catalog, type Maker, type ToolPlan } from './plan.ts';

export interface Observation {
  found: boolean;
  data?: unknown;
  code?: string;
}

export interface Snapshot {
  rows: Record<string, number>;
  activity: number;
  outbox: number;
  objects: Observation[];
}

export interface Scope {
  accountId: string;
  subAccountId: string | null;
}

const ISO_TIME = /^\d{4}-\d{2}-\d{2}T\d{2}:\d{2}:\d{2}(\.\d+)?(Z|[+-]\d{2}:\d{2})$/;
const TABLE = /^[a-z_][a-z0-9_]*(\.[a-z_][a-z0-9_]*)?$/;

const NOT_A_CHANGE: Readonly<Record<string, string>> = { '"wallet"."transfer"': "kind NOT IN ('refill', 'expire') AND op_key NOT LIKE 'close:%'" };

function whereOf(table: string, place: string): string {
  const kept = NOT_A_CHANGE[table];
  const parts = [place, kept].filter((part): part is string => part !== undefined && part !== '');
  return parts.length ? `WHERE ${parts.join(' AND ')}` : '';
}

const SIGNED = /([A-Za-z0-9_-]{8,})\.([A-Za-z0-9_-]{16,})$/;

function withoutExpiry(value: string): string {
  const match = SIGNED.exec(value);
  if (!match?.[1]) return value;
  let claims: unknown;
  try {
    claims = JSON.parse(Buffer.from(match[1], 'base64url').toString('utf8'));
  } catch {
    return value;
  }
  if (claims === null || typeof claims !== 'object' || Array.isArray(claims) || !('e' in claims)) return value;
  const rest = Object.fromEntries(Object.entries(claims).filter(([key]) => key !== 'e'));
  return `${value.slice(0, match.index)}<signed ${JSON.stringify(rest)}>`;
}

export function normalise(value: unknown): unknown {
  if (typeof value === 'string') return ISO_TIME.test(value) ? '<time>' : withoutExpiry(value);
  if (Array.isArray(value)) return value.map(normalise);
  if (value !== null && typeof value === 'object') {
    const entries = Object.entries(value as Record<string, unknown>);
    const counters = new Set(entries.filter(([key, entry]) => (key === 'version' || key.endsWith('Version')) && typeof entry === 'number').map(([, entry]) => entry));
    const summary = (entry: unknown) => entry !== null && typeof entry === 'object' && !Array.isArray(entry) && counters.has((entry as Record<string, unknown>)['number']);
    return Object.fromEntries(
      entries.filter(([key, entry]) => key !== 'version' && key !== 'cursor' && !key.endsWith('Version') && !summary(entry)).map(([key, entry]) => [key, normalise(entry)]),
    );
  }
  return value;
}

export function describe(value: unknown): string {
  return JSON.stringify(value, null, 0) ?? String(value);
}

export function singular(field: string, list: boolean): string {
  return list ? field.replace(/Ids$/, 'Id').replace(/^ids$/, 'id') : field;
}

export class CheckFailure extends Error {
  override name = 'CheckFailure';
}

export function must(condition: boolean, message: string): asserts condition {
  if (!condition) throw new CheckFailure(message);
}

export function mustEqual(actual: unknown, expected: unknown, message: string): void {
  must(isDeepStrictEqual(actual, expected), `${message}\n  expected: ${describe(expected)}\n  actual:   ${describe(actual)}`);
}

interface TableInfo {
  name: string;
  columns: string[];
  bytes: string[];
  hasSubAccount: boolean;
  hasAccount: boolean;
}

export const exampleInputs = new WeakSet<object>();

function inputsOf(tool: AnyTool, examplesFirst: boolean, needs: Record<string, Maker>): { raw: Record<string, unknown>; example: boolean }[] {
  const random = fc.sample(inputArbitrary(tool), 12).map((raw) => ({ raw, example: false }));
  const examples = examplesOf(tool).map((raw) => ({ raw, example: true }));
  return examplesFirst || Object.keys(needs).length > 0 ? [...examples, ...random] : [...random, ...examples];
}

function declaredLast(makers: Record<string, Maker>): [string, Maker][] {
  return Object.entries(makers).sort(([, a], [, b]) => Number(a.kind === 'declared') - Number(b.kind === 'declared'));
}

export function madeIn(maker: Maker, place: ToolPlan['place']): ToolPlan['place'] {
  return maker.kind === 'tool' && maker.tool.scope !== 'either' ? maker.tool.scope : place;
}

function producerPlan(plan: ToolPlan): ToolPlan {
  const scope = plan.producer?.scope;
  return scope === 'account' || scope === 'sub-account' ? { ...plan, place: scope } : plan;
}

export function operatorsOwn(tool: AnyTool): boolean {
  return tool.principals.includes('operator') && OPERATOR_OWN_MODULES.includes(tool.permission.module);
}

export class Probe {
  readonly h: Harness;
  readonly catalog: Catalog;
  #tables: Promise<TableInfo[]> | null = null;
  readonly #countQueries = new Map<boolean, { name: string; text: string }>();
  readonly #owners = new Map<string, Session>();
  readonly #steady = new Map<string, boolean>();

  constructor(h: Harness) {
    this.h = h;
    this.catalog = catalog(h.registry, h.recordProducer, Object.keys(h.makers), h.makerOwners);
    knownRecords.length = 0;
    knownUsers.splice(0, knownUsers.length, h.world.user('Sam').id);
  }

  async warm(plan: ToolPlan): Promise<void> {
    const producer = recordProducer(this.catalog);
    if (!producer || plan.place !== 'sub-account') return;
    while (knownRecords.length < 3) await this.makeOne(plan, { kind: 'tool', tool: producer, take: 'id', needs: {} }, new Map(), 'id');
  }

  async #fill(plan: ToolPlan, tool: AnyTool, raw: Record<string, unknown>, needs: Record<string, Maker>, shared: Map<string, unknown>, fromExample = false): Promise<Record<string, unknown>> {
    const input: Record<string, unknown> = { ...raw };
    const lists = new Set(referenceListFields(tool));
    for (const [need, inner] of declaredLast(needs)) {
      const one = singular(need, lists.has(need));
      if (!shared.has(one)) shared.set(one, await this.makeOne(plan, inner, shared, one, fromExample));
      input[need] = lists.has(need) ? [shared.get(one)] : shared.get(one);
    }
    return input;
  }

  async makeOne(plan: ToolPlan, maker: Maker, shared: Map<string, unknown>, field: string, fromExample = false): Promise<unknown> {
    if (maker.kind === 'user') return this.h.world.user('Owner of Harbor').id;
    if (maker.kind === 'account') return this.harbor.id;
    if (maker.kind === 'listed') return this.#listed(plan, maker, field);
    if (maker.kind === 'declared') return this.#declared(plan, maker.name, field, shared);
    const via = maker.kind === 'tool' ? maker : maker.via;
    const makerOwner = this.owner({ ...plan, place: madeIn(maker, plan.place) });
    let last: Outcome | null = null;
    for (const { raw, example } of inputsOf(via.tool, fromExample, via.needs)) {
      const input = await this.#fill(plan, via.tool, raw, via.needs, shared, example);
      last = await makerOwner.driver('rest').call(via.tool.name, input);
      if (!last.ok) continue;
      if (maker.kind === 'entry') {
        const entry = last.operation?.entryId ?? (await this.entryOf(plan, via.tool.name));
        if (await this.#changed(entry)) return entry;
        continue;
      }
      const value = valueAt(last.data, maker.take);
      if (typeof value !== 'string') continue;
      if (via.tool === recordProducer(this.catalog)) knownRecords.push(value);
      return value;
    }
    if (maker.kind === 'tool') {
      const kept = await this.#kept(plan, via.tool, maker.take, last);
      const id = kept && valueAt(kept, 'id');
      if (typeof id === 'string') return id;
    }
    throw new CheckFailure(`${via.tool.name} as Owner of Harbor could not make the object ${field} names, and ${placeReader(this.catalog, via.tool)?.name ?? 'no read of its group'} shows no one object of the place to take instead: ${describe(last)}`);
  }

  async #kept(plan: ToolPlan, write: AnyTool, take: string, refusal: Outcome | null): Promise<Record<string, unknown> | null> {
    if (refusal === null || refusal.ok || refusal.error.code !== 'invalid_input') return null;
    const reader = placeReader(this.catalog, write);
    if (!reader) return null;
    const outcome = await this.owner(plan).driver('rest').call(reader.name, {});
    if (!outcome.ok || outcome.data === null || typeof outcome.data !== 'object') return null;
    const data = outcome.data as Record<string, unknown>;
    if (typeof valueAt(data, take) === 'string') {
      const at = take.slice(0, -'id'.length).replace(/\.$/, '');
      const object = at === '' ? data : valueAt(data, at);
      return object !== null && typeof object === 'object' ? (object as Record<string, unknown>) : null;
    }
    const lists = Object.values(data).filter((value): value is unknown[] => Array.isArray(value));
    const objects = lists.length === 1 ? (lists[0] ?? []) : [];
    const [only] = objects;
    return objects.length === 1 && only !== null && typeof only === 'object' && typeof (only as Record<string, unknown>)['id'] === 'string' ? (only as Record<string, unknown>) : null;
  }

  async example(plan: ToolPlan, example: Record<string, unknown>): Promise<Record<string, unknown>> {
    const out = { ...example };
    exampleInputs.add(out);
    const shared = new Map<string, unknown>();
    for (const [field, maker] of Object.entries(plan.optional)) {
      if (typeof out[field] === 'string') out[field] = await this.makeOne(plan, maker, shared, field, true);
    }
    const made = (field: string): boolean => plan.place === 'account' && field in plan.optional;
    if (typeof out['subAccountId'] === 'string' && !made('subAccountId')) out['subAccountId'] = this.acme.id;
    if (Array.isArray(out['subAccountIds']) && !made('subAccountIds')) out['subAccountIds'] = [this.acme.id];
    return out;
  }

  async recordsChange(outcome: Extract<Outcome, { ok: true }>): Promise<boolean> {
    const entry = outcome.operation?.entryId;
    return typeof entry !== 'string' || (await this.#changed(entry));
  }

  async #changed(entryId: string): Promise<boolean> {
    const { rows } = await this.h.pools.admin.query<{ n: string }>('SELECT count(*) AS n FROM activity_log_lines WHERE entry_id = $1 AND before IS DISTINCT FROM after', [entryId]);
    return Number(rows[0]?.n ?? 0) > 0;
  }

  async #declared(plan: ToolPlan, name: string, field: string, shared: ReadonlyMap<string, unknown>): Promise<string> {
    const make = this.h.makers[name];
    if (!make) throw new CheckFailure(`no module file declares a maker for ${name}`);
    const owner = {
      call: (tool: string, input: unknown) => {
        const scope = this.catalog.get(tool)?.scope;
        return this.owner({ ...plan, place: scope === 'account' || scope === 'sub-account' ? scope : plan.place }).driver('rest').call(tool, input);
      },
    };
    return make({
      tool: plan.tool.name,
      field,
      subAccountId: this.placeId(plan),
      made: Object.fromEntries(shared),
      fakes: this.h.fakes,
      call: async (tool, input) => {
        const outcome = await owner.call(tool, input);
        must(outcome.ok, `${tool}, called to make the ${name} ${field} names for ${plan.tool.name}, failed: ${describe(outcome)}`);
        return outcome.data as Record<string, unknown>;
      },
    });
  }

  async exampleFill(plan: ToolPlan, input: Readonly<Record<string, unknown>>, name: string = plan.tool.name): Promise<Record<string, unknown>> {
    const fill = this.h.exampleFills[name];
    if (!fill) return {};
    const driver = this.owner(plan).driver('rest');
    return fill({
      tool: name,
      subAccountId: this.placeId(plan),
      fakes: this.h.fakes,
      input,
      call: async (tool, given) => {
        const outcome = await driver.call(tool, given);
        must(outcome.ok, `${tool}, called to fill an example of ${name}, failed: ${describe(outcome)}`);
        return outcome.data as Record<string, unknown>;
      },
    });
  }

  async setUp(plan: ToolPlan): Promise<null> {
    if (plan.setup !== null) await this.#declared(plan, plan.setup, '', new Map());
    return null;
  }

  async #listed(plan: ToolPlan, maker: Extract<Maker, { kind: 'listed' }>, field: string): Promise<string> {
    const shown = async () => {
      const outcome = await this.owner(plan).driver('rest').call(maker.list.name, {});
      must(outcome.ok, `${maker.list.name} as Owner of Harbor failed: ${describe(outcome)}`);
      return ((outcome.data as Record<string, unknown>)[maker.field] as { id?: unknown }[] | undefined) ?? [];
    };
    let items = await shown();
    if (items.length === 0) {
      const producer = maker.twice;
      for (const raw of [...fc.sample(inputArbitrary(producer), 12), ...examplesOf(producer)]) {
        const first = await this.maker(plan, producer).driver('rest').call(producer.name, raw);
        if (!first.ok) continue;
        if ((await this.maker(plan, producer).driver('rest').call(producer.name, raw)).ok) break;
      }
      items = await shown();
    }
    const id = items[0]?.id;
    if (typeof id !== 'string') throw new CheckFailure(`${maker.list.name} shows no object for ${field}, even after ${maker.twice.name} made two objects from one input`);
    return id;
  }

  async make(plan: ToolPlan, shared: Map<string, unknown> = new Map(), fromExample = false): Promise<Record<string, unknown>> {
    for (const [field, maker] of declaredLast(plan.makers)) {
      const one = singular(field, plan.referenceLists.includes(field));
      if (!shared.has(one)) shared.set(one, await this.makeOne(plan, maker, shared, one, fromExample));
    }
    const object: Record<string, unknown> = Object.fromEntries(shared);
    for (const field of plan.referenceLists) object[field] = [shared.get(singular(field, true))];
    return object;
  }

  async entryOf(plan: ToolPlan, action: string): Promise<string> {
    const undo = undoTool(this.h.registry);
    const group = undo ? undo.name.split('.').slice(0, -1).join('.') : '';
    const list = this.h.registry.tools.find(
      (tool) => tool.actionClass === 'read' && tool.name.startsWith(`${group}.`) && requiredInputFields(tool).length === 0 && 'entries' in tool.output.shape,
    );
    if (!list) throw new CheckFailure(`no read tool lists the Activity log entries ${undo?.name ?? 'the undo tool'} takes`);
    const outcome = await this.owner(plan).driver('rest').call(list.name, {});
    must(outcome.ok, `${list.name} as Owner of Harbor failed: ${describe(outcome)}`);
    const entries = (outcome.data as { entries?: { id: string; action: string }[] }).entries ?? [];
    const entry = entries.find((candidate) => candidate.action === action);
    if (!entry) throw new CheckFailure(`${list.name} shows no entry for ${action}, newest first: ${describe(entries.slice(0, 3))}`);
    return entry.id;
  }

  get harbor() {
    return this.h.world.account('Harbor');
  }

  get acme() {
    return this.h.world.subAccount('Acme');
  }

  placeId(plan: ToolPlan): string | null {
    return plan.place === 'sub-account' ? this.acme.id : null;
  }

  scope(plan: ToolPlan, wholeAccount = false): Scope {
    return { accountId: this.harbor.id, subAccountId: wholeAccount ? null : this.placeId(plan) };
  }

  caller(plan: ToolPlan): Session {
    const approved = this.h.operatorTools.has(plan.tool.name);
    if (!operatorsOwn(plan.tool) && !approved) return this.owner(plan);
    if (approved && plan.place !== 'sub-account') throw new CheckFailure(`${plan.tool.name} runs at Account scope, where the harness has no Operator approved for the Account's own data`);
    const key = `${approved ? 'approved ' : ''}operator ${plan.place}`;
    let session = this.#owners.get(key);
    if (!session) {
      const operator = approved
        ? this.h.operator('Harbor', { subAccount: 'Acme', mode: 'change' })
        : this.h.operator('Harbor', plan.place === 'sub-account' ? { subAccount: 'Acme' } : {});
      const [only] = operator.drivers;
      if (!only) throw new Error(`${operator.label} has no driver`);
      session = { ...operator, drivers: [only], driver: () => only };
      this.#owners.set(key, session);
    }
    return session;
  }

  maker(plan: ToolPlan, producer: AnyTool): Session {
    return this.h.operatorTools.has(producer.name) ? this.caller({ ...plan, tool: producer }) : this.owner(plan);
  }

  owner(plan: ToolPlan): Session {
    let session = this.#owners.get(plan.place);
    if (!session) {
      session = this.h.as('Owner of Harbor', { subAccount: plan.place === 'sub-account' ? 'Acme' : null });
      this.#owners.set(plan.place, session);
    }
    return session;
  }

  async ownerCall(plan: ToolPlan, tool: AnyTool, input: unknown): Promise<Record<string, unknown>> {
    const outcome = await this.owner(plan).driver('rest').call(tool.name, input);
    must(outcome.ok, `${tool.name} as Owner of Harbor failed while setting up: ${describe(outcome)}`);
    return outcome.data as Record<string, unknown>;
  }

  async produce(subject: ToolPlan, fromExample = false): Promise<Record<string, unknown>> {
    const plan = producerPlan(subject);
    const producer = plan.producer;
    if (!producer) throw new CheckFailure(`${plan.tool.name} names an object, but no create tool of ${plan.group} makes one`);
    if (plan.producerSetup !== null) await this.#declared(plan, plan.producerSetup, '', new Map());
    let last: Outcome | null = null;
    for (const { raw, example } of inputsOf(producer, fromExample, plan.producerNeeds)) {
      const shared = new Map<string, unknown>();
      const input = await this.#fill(plan, producer, raw, plan.producerNeeds, shared, example);
      last = await this.maker(plan, producer).driver('rest').call(producer.name, input);
      if (!last.ok) continue;
      const lists = plan.referenceLists.length ? await this.make(plan, shared, example) : {};
      const made = plan.produces === null ? last.data : valueAt(last.data, plan.produces);
      if (made === null || typeof made !== 'object') continue;
      return { ...lists, ...(made as Record<string, unknown>) };
    }
    const kept = await this.#kept(plan, producer, plan.produces === null ? 'id' : `${plan.produces}.id`, last);
    if (kept) return { ...(plan.referenceLists.length ? await this.make(plan, new Map(), fromExample) : {}), ...kept };
    throw new CheckFailure(`${producer.name} as ${this.maker(plan, producer).label} could not make an object, and ${placeReader(this.catalog, producer)?.name ?? 'no read of its group'} shows no one object of the place to take instead: ${describe(last)}`);
  }

  async file(plan: ToolPlan): Promise<Record<string, unknown>> {
    const { filer } = plan;
    const [field] = plan.references;
    if (!filer || field === undefined) throw new CheckFailure(`${plan.tool.name} names an object, but nothing makes or files one`);
    let last: Outcome | null = null;
    for (const input of fc.sample(inputArbitrary(filer), 10)) {
      if (filer.spends === false && !isSensitive(filer, filer.input.parse(input))) continue;
      const agent = this.h.assistant('Owner of Harbor', { subAccount: plan.place === 'sub-account' ? 'Acme' : null, spendingLeftMicros: 0 });
      last = await agent.driver('mcp').call(filer.name, input);
      if (last.ok || last.error.code !== 'approval_required' || !last.error.approval) continue;
      const object = { [field]: last.error.approval.id };
      const seen = await this.observe(plan, object);
      must(
        seen === null || seen.found,
        `${filer.name} filed ${last.error.approval.id} for an agent, but ${plan.reader?.name ?? 'the reader'} does not find it as ${plan.group}'s object: ${describe(seen)}`,
      );
      return object;
    }
    throw new CheckFailure(`${plan.tool.name} names an object no create tool makes, and an agent's call to ${filer.name} filed none: ${describe(last)}`);
  }

  async observe(plan: ToolPlan, object: Record<string, unknown>): Promise<Observation | null> {
    const { reader, records, tables } = plan.observer;
    if (reader && this.#steady.get(reader.tool.name) !== false) {
      if (!fieldsFor(requiredInputFields(reader.tool), object)) return null;
      const input = Object.fromEntries(Object.entries(reader.input).flatMap(([to, from]) => (from in object ? [[to, object[from]]] : [])));
      const read = async (): Promise<Observation> => {
        const outcome = await this.owner(producerPlan(plan)).driver('rest').call(reader.tool.name, input);
        return outcome.ok ? { found: true, data: normalise(outcome.data) } : { found: false, code: outcome.error.code };
      };
      const first = await read();
      if (this.#steady.has(reader.tool.name)) return first;
      const steady = isDeepStrictEqual(first, await read());
      this.#steady.set(reader.tool.name, steady);
      if (steady) return first;
      must(
        records !== null || tables.length > 0,
        `${reader.tool.name} answers differently on two reads in a row (it issues something each call), so it cannot show ${plan.tool.name}'s object, and the plan has no Records or tables to show it instead`,
      );
    }
    const seen: Record<string, unknown> = {};
    if (records) {
      for (const field of records.fields) {
        const value = object[field];
        const id: unknown = Array.isArray(value) ? value[0] : value;
        if (typeof id !== 'string') continue;
        const outcome = await this.owner(plan).driver('rest').call(records.tool.name, { id });
        seen[`record ${field}`] = outcome.ok ? normalise(outcome.data) : { found: false, code: outcome.error.code };
      }
    }
    if (tables.length) seen['rows'] = await this.rows(plan, tables, records !== null);
    return Object.keys(seen).length ? { found: true, data: seen } : null;
  }

  async rows(plan: ToolPlan, tables: readonly string[], recordsShown: boolean): Promise<Record<string, string[]>> {
    const info = await this.#tableInfo();
    const out: Record<string, string[]> = {};
    for (const name of tables) {
      const [schema, table] = name.includes('.') ? (name.split('.') as [string, string]) : ['public', name];
      const found = info.find((entry) => entry.name === `"${schema}"."${table}"`);
      if (!found) continue;
      if (recordsShown && found.columns.includes('record_id') && !found.columns.includes('id')) continue;
      if (found.bytes.length && !found.columns.includes('deleted_at')) continue;
      const sub = plan.place === 'sub-account' && found.hasSubAccount;
      const [place, values] = sub
        ? found.hasAccount
          ? ['(sub_account_id = $1 OR (sub_account_id IS NULL AND account_id = $2))', [this.acme.id, this.harbor.id]]
          : ['sub_account_id = $1', [this.acme.id]]
        : found.hasAccount
          ? ['account_id = $1', [this.harbor.id]]
          : ['', []];
      const { rows } = await this.h.pools.admin.query<Record<string, unknown>>(`SELECT * FROM ${found.name} ${whereOf(found.name, place)}`, values);
      out[name] = rows
        .filter((row) => row['deleted_at'] === undefined || row['deleted_at'] === null)
        .map((row) =>
          Object.fromEntries(
            Object.entries(row)
              .filter(([key]) => key !== 'version' && !key.endsWith('_version') && !found.bytes.includes(key))
              .map(([key, value]) => [key, value instanceof Date ? '<time>' : value]),
          ),
        )
        .map((row) => JSON.stringify(normalise(row)))
        .sort();
    }
    return out;
  }

  async #tableInfo(): Promise<TableInfo[]> {
    this.#tables ??= (async () => {
      const names = [...new Set(this.h.registry.tools.flatMap((tool) => tool.tables))].filter((name) => TABLE.test(name)).sort();
      const out: TableInfo[] = [];
      for (const name of names) {
        const [schema, table] = name.includes('.') ? (name.split('.') as [string, string]) : ['public', name];
        const { rows } = await this.h.pools.admin.query<{ column_name: string; data_type: string }>(
          `SELECT column_name, data_type FROM information_schema.columns WHERE table_schema = $1 AND table_name = $2`,
          [schema, table],
        );
        if (rows.length === 0) continue;
        const columns = rows.map((row) => row.column_name);
        out.push({ name: `"${schema}"."${table}"`, columns, bytes: rows.filter((row) => row.data_type === 'bytea').map((row) => row.column_name), hasSubAccount: columns.includes('sub_account_id'), hasAccount: columns.includes('account_id') });
      }
      return out;
    })();
    return this.#tables;
  }

  async existingTables(tool: AnyTool): Promise<string[]> {
    const info = await this.#tableInfo();
    return tool.tables.filter((name) => {
      const [schema, table] = name.includes('.') ? (name.split('.') as [string, string]) : ['public', name];
      return info.some((entry) => entry.name === `"${schema}"."${table}"`);
    });
  }

  #countQuery(tables: readonly TableInfo[], subAccount: boolean): { name: string; text: string } {
    const known = this.#countQueries.get(subAccount);
    if (known) return known;
    const counts = tables.map((table, i) => {
      const place = table.hasSubAccount && subAccount ? 'sub_account_id = $2::uuid' : table.hasAccount ? 'account_id = $1::uuid' : '';
      return `(SELECT count(*) FROM ${table.name} ${whereOf(table.name, place)}) AS t${i}`;
    });
    const tenant = subAccount ? 'account_id = $1::uuid AND sub_account_id = $2::uuid' : 'account_id = $1::uuid';
    const text = `SELECT ${[...counts, `(SELECT count(*) FROM activity_log WHERE ${tenant}) AS activity`, `(SELECT count(*) FROM outbox_events WHERE ${tenant}) AS outbox`].join(', ')}, $2::uuid IS NULL AS account_scope`;
    const query = { name: `snapshot-${createHash('sha256').update(text).digest('base64url')}`, text };
    this.#countQueries.set(subAccount, query);
    return query;
  }

  async snapshot(scope: Scope, objects: readonly Record<string, unknown>[], plan: ToolPlan): Promise<Snapshot> {
    const admin = this.h.pools.admin;
    const rows: Record<string, number> = {};
    const observed: Observation[] = [];
    for (const object of objects) {
      const observation = await this.observe(plan, object);
      if (observation) observed.push(observation);
    }
    const tables = await this.#tableInfo();
    const query = this.#countQuery(tables, scope.subAccountId !== null);
    const { rows: counted } = await admin.query<Record<string, string>>({ ...query, values: [scope.accountId, scope.subAccountId] });
    const row = counted[0] ?? {};
    tables.forEach((table, i) => {
      rows[table.name] = Number(row[`t${i}`] ?? 0);
    });
    const activity = { rows: [{ n: row['activity'] ?? '0' }] };
    const outbox = { rows: [{ n: row['outbox'] ?? '0' }] };
    return { rows, activity: Number(activity.rows[0]?.n ?? 0), outbox: Number(outbox.rows[0]?.n ?? 0), objects: observed };
  }
}
