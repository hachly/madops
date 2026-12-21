// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { readFileSync } from 'node:fs';
import type { Harness } from '../../tests/src/boot.ts';
import type { Driver, Outcome } from '../../tests/src/drivers.ts';
import type { Expect } from '../../tests/src/acceptance/types.ts';
import * as C from '../contracts/contacts.ts';
import * as R from '../contracts/records.ts';
import type { Contract, Filter, In, Out } from '../contracts/shared.ts';

export { C, R };

export const ADMIN = 'Acme Admin';
export const OWNER = 'Owner of Harbor';
export const BIRCH_ADMIN = 'Birch Admin';

export function rest(h: Harness, who: string, subAccount: string | null = 'Acme'): Driver {
  return h.as(who, { subAccount }).driver('rest');
}

export function staff(h: Harness, who: string, subAccount: string | null = 'Acme'): readonly Driver[] {
  return h.as(who, { subAccount }).drivers;
}

export function userId(h: Harness, who: string): string {
  return h.world.user(who).id;
}

export function call<K extends Contract>(d: Driver, tool: K, input: In<K>, options?: Parameters<Driver['call']>[2]): Promise<Outcome> {
  return d.call(tool.name, input, options);
}

export async function done<K extends Contract>(expect: Expect, d: Driver, tool: K, input: In<K>, what: string): Promise<Out<K>> {
  return shaped(expect, tool, await call(d, tool, input), what);
}

export function shaped<K extends Contract>(expect: Expect, tool: K, outcome: Outcome, what: string): Out<K> {
  const data = expect.done<unknown>(outcome, what);
  const parsed = tool.output.safeParse(data);
  if (!parsed.success) throw new Error(`${what}: ${tool.name} answered outside its contract: ${parsed.error.message.slice(0, 600)}`);
  return parsed.data as Out<K>;
}

export function refused(expect: Expect, outcome: Outcome, code: string, what: string, path?: string): string {
  expect.refused(outcome, code, what);
  if (outcome.ok) return '';
  if (path !== undefined) {
    const paths = (outcome.error.fields ?? []).map((field) => field.path);
    expect.ok(paths.some((p) => p === path || p.startsWith(`${path}.`)), `${what}: expected a field problem at ${path}, got ${JSON.stringify(outcome.error)}`);
  }
  return `${outcome.error.message} ${(outcome.error.fields ?? []).map((f) => `${f.path}: ${f.message}`).join(' ')}`;
}

export function forbidden(expect: Expect, outcome: Outcome, what: string): void {
  refused(expect, outcome, 'forbidden', what);
}

export function unknownField(expect: Expect, outcome: Outcome, path: string, what: string): void {
  refused(expect, outcome, 'invalid_input', what, path);
}

export function mentions(expect: Expect, text: string, words: readonly string[], what: string): void {
  for (const word of words) expect.ok(text.toLowerCase().includes(word.toLowerCase()), `${what}: expected the message to mention "${word}", got: ${text}`);
}

export type RoleSpec = { rights: Record<string, readonly string[]>; onlyAssigned?: boolean; hiddenFields?: readonly string[] };

const ALL = ['view', 'create', 'edit', 'delete', 'export', 'send'] as const;

export function contactRights(without: readonly string[] = [], module = 'contacts'): RoleSpec['rights'] {
  const rights: Record<string, readonly string[]> = { contacts: ALL, notes: ALL, tasks: ALL, workflows: ALL, conversations: ALL };
  rights[module] = ALL.filter((action) => !without.includes(action));
  return rights;
}

export const VIEW_ONLY: RoleSpec = { rights: { ...contactRights(), contacts: ['view'], notes: ['view'] } };
export const HIDES_BUDGET: RoleSpec = { rights: contactRights(), hiddenFields: ['budget'] };

let roles = 0;

async function assignedOnlyRoleId(h: Harness): Promise<string> {
  const { rows } = await h.pools.migrator.query<{ id: string }>("SELECT id FROM roles WHERE name = 'Assigned to me only' AND deleted_at IS NULL");
  const id = rows[0]?.id;
  if (!id) throw new Error('the seed has no "assigned to me only" Role');
  return id;
}

export async function withRole<T>(h: Harness, who: string, spec: RoleSpec | 'assigned', fn: () => Promise<T>): Promise<T> {
  const owner = await h.tenant(OWNER, null);
  const roleId = spec === 'assigned' ? await assignedOnlyRoleId(h) : (await h.roles.create(owner, { name: `Step role ${++roles}`, ...spec })).id;
  if (!roleId) throw new Error('the Role has no id');
  await h.roles.assign(owner, userId(h, who), { roleId });
  try {
    return await fn();
  } finally {
    await h.roles.assign(await h.tenant(OWNER, null), userId(h, who), { builtIn: 'user' });
  }
}

interface SeedContact {
  name: string;
  subAccount: string;
  email?: string;
  phone?: string;
}

interface SeedCast {
  contacts: SeedContact[];
  fields: string[];
  fieldTypes: Record<string, string>;
}

const SEED = JSON.parse(readFileSync(new URL('../seed.json', import.meta.url), 'utf8')) as { cast: SeedCast };

export type Contact = Out<typeof C.ContactGet>;

const identities = new WeakMap<Harness, { step: string | null; values: Map<string, string> }>();
const RUN_TAG = Date.now().toString(36).slice(-4);
let minted = 0;

export function ident(h: Harness, value: string): string {
  let scope = identities.get(h);
  if (!scope || scope.step !== h.currentStep) {
    scope = { step: h.currentStep, values: new Map() };
    identities.set(h, scope);
  }
  const known = scope.values.get(value);
  if (known !== undefined) return known;
  const n = ++minted;
  const email = /^([^@\s]+)@([^@\s]+)$/.exec(value);
  const phone = /^\+1(\d{3})\d{7}$/.exec(value);
  const domain = /^[a-z0-9-]+(\.[a-z0-9-]+)+$/.test(value);
  const mine = email
    ? `${email[1]}.${RUN_TAG}${n}@${email[2]}`
    : phone
      ? `+1${phone[1]}7${String(n % 1_000_000).padStart(6, '0')}`
      : domain
        ? `s${RUN_TAG}${n}.${value}`
        : value;
  scope.values.set(value, mine);
  return mine;
}

export function typedEmail(email: string): string {
  const [local = '', domain = ''] = email.split('@');
  return `${local.toUpperCase()}@${domain.charAt(0).toUpperCase()}${domain.slice(1)}`;
}

export function typedPhone(phone: string, style: 'brackets' | 'dashed' | 'dotted' = 'brackets'): string {
  const d = phone.replace(/^\+1/, '');
  if (style === 'brackets') return `(${d.slice(0, 3)}) ${d.slice(3, 6)}-${d.slice(6)}`;
  const sep = style === 'dashed' ? '-' : '.';
  return [d.slice(0, 3), d.slice(3, 6), d.slice(6)].join(sep);
}

export async function cast(h: Harness, expect: Expect, name: string, extra: Partial<In<typeof C.ContactCreate>> = {}, options: { shared?: boolean } = {}): Promise<Contact> {
  const seed = SEED.cast.contacts.find((contact) => contact.name === name);
  if (!seed) throw new Error(`the seed's cast has no Contact "${name}"`);
  const [firstName = name, ...others] = seed.name.split(' ');
  const own = (value: string) => (options.shared ? value : ident(h, value));
  const input: In<typeof C.ContactCreate> = {
    firstName,
    ...(others.length ? { lastName: others.join(' ') } : {}),
    ...(seed.email === undefined ? {} : { email: own(seed.email) }),
    ...(seed.phone === undefined ? {} : { phone: own(seed.phone) }),
    ...extra,
  };
  if (input.email === undefined && input.phone === undefined) input.email = own(`${firstName.toLowerCase()}@example.com`);
  return done(expect, rest(h, OWNER, seed.subAccount), C.ContactCreate, input, `adding the cast Contact ${name}`);
}

export const ada = (h: Harness, expect: Expect, extra: Partial<In<typeof C.ContactCreate>> = {}, options: { shared?: boolean } = {}) => cast(h, expect, 'Ada Lovelace', extra, options);
export const bob = (h: Harness, expect: Expect, extra: Partial<In<typeof C.ContactCreate>> = {}, options: { shared?: boolean } = {}) => cast(h, expect, 'Bob', extra, options);

let made = 0;

const IMPORTED = ['firstName', 'lastName', 'email', 'phone', 'city'] as const;
const csvCell = (value: string): string => (/[",\r\n]/.test(value) ? `"${value.replace(/"/g, '""')}"` : value);

export async function many(
  h: Harness,
  expect: Expect,
  n: number,
  make: (i: number) => Partial<In<typeof C.ContactCreate>> = () => ({}),
  subAccount = 'Acme',
  tags: readonly string[] = [],
): Promise<string[]> {
  const batch = ++made;
  const base = (i: number): In<typeof C.ContactCreate> => ({ firstName: `Person${batch}x${i}`, email: `p${batch}x${i}@example.com`, ...make(i) });
  const owner = rest(h, OWNER, subAccount);
  const rows = Array.from({ length: n }, (_, i) => base(i));
  const importable = rows.every((row) => Object.entries(row).every(([key, value]) => value === undefined || key === 'fields' || (IMPORTED as readonly string[]).includes(key)));
  if (n > 25 && importable && h.registry.get(C.ImportStart.name)) {
    const keys = [...new Set(rows.flatMap((row) => Object.keys(row.fields ?? {})))];
    const header = [...IMPORTED, ...keys];
    const lines = [header.join(',')];
    for (const row of rows) lines.push([...IMPORTED.map((column) => String(row[column] ?? '')), ...keys.map((key) => String(row.fields?.[key] ?? ''))].map(csvCell).join(','));
    const job = await done(
      expect,
      owner,
      C.ImportStart,
      {
        fileName: `cast-${batch}.csv`,
        contentBase64: Buffer.from(lines.join('\n')).toString('base64'),
        mapping: Object.fromEntries(header.map((column) => [column, column])),
        tags: [...tags],
      },
      `importing ${n} Contacts`,
    );
    const finished = await waitImport(expect, owner, job.id);
    expect.equal(finished.added, n, `the import of ${n} Contacts adds them all: ${JSON.stringify((finished.results ?? []).filter((r) => r.outcome !== 'added').slice(0, 3))}`);
    return [...(finished.results ?? [])].sort((a, b) => a.row - b.row).flatMap((row) => (row.contactId ? [row.contactId] : []));
  }
  const ids: string[] = [];
  for (const input of rows) {
    if (tags.length) input.tags = [...(input.tags ?? []), ...tags];
    ids.push((await done(expect, owner, C.ContactCreate, input, `adding Contact ${ids.length + 1} of ${n}`)).id);
  }
  return ids;
}

export async function waitImport(expect: Expect, d: Driver, id: string): Promise<Out<typeof C.ImportGet>> {
  return poll(async () => {
    const job = await done(expect, d, C.ImportGet, { id, results: true }, 'reading the import');
    return job.status === 'finished' ? job : null;
  }, 'the import to finish');
}

export async function poll<T>(check: () => Promise<T | null>, what: string, ms = 120_000): Promise<T> {
  const until = Date.now() + ms;
  for (;;) {
    const value = await check();
    if (value !== null) return value;
    if (Date.now() > until) throw new Error(`timed out waiting for ${what}`);
    await new Promise((resolve) => setTimeout(resolve, 50));
  }
}

export async function getContact(expect: Expect, d: Driver, id: string, what = 'reading the Contact'): Promise<Contact> {
  return done(expect, d, C.ContactGet, { id }, what);
}

export async function notFound(expect: Expect, d: Driver, id: string, what: string): Promise<void> {
  expect.refused(await call(d, C.ContactGet, { id }), 'not_found', what);
}

export type Field = Out<typeof R.CustomFieldCreate>;

export function slug(name: string): string {
  return name
    .toLowerCase()
    .replace(/[^a-z0-9]+/g, '-')
    .replace(/^-|-$/g, '');
}

export async function field(h: Harness, expect: Expect, name: string, subAccount = 'Acme'): Promise<Field> {
  const admin = rest(h, subAccount === 'Acme' ? ADMIN : `${subAccount} Admin`, subAccount);
  const list = await done(expect, admin, R.CustomFieldList, { kind: 'contact' }, 'listing custom fields');
  const found = list.fields.find((f) => f.key === slug(name));
  if (found) return found;
  const type = SEED.cast.fieldTypes[name];
  if (!type) throw new Error(`the seed's cast gives no type for the field "${name}"`);
  const [kind = 'text', detail = ''] = type.split(':').map((part) => part.trim());
  const input: In<typeof R.CustomFieldCreate> = { kind: 'contact', name, type: kind as In<typeof R.CustomFieldCreate>['type'] };
  if (kind === 'single-choice') input.options = detail.split(',').map((option) => option.trim());
  if (kind === 'calculated') {
    const ids: string[] = [];
    for (const input of detail.split('+').map((part) => part.trim())) ids.push((await field(h, expect, input, subAccount)).id);
    input.formula = { op: 'sum', fieldIds: ids };
  }
  return done(expect, admin, R.CustomFieldCreate, input, `adding the field ${name}`);
}

export async function label(
  h: Harness,
  expect: Expect,
  name: string,
  spec: Omit<In<typeof R.LinkLabelCreate>, 'name'> = { fromKind: 'contact', toKind: 'contact' },
): Promise<Out<typeof R.LinkLabelCreate>> {
  const admin = rest(h, ADMIN);
  const found = (await done(expect, admin, R.LinkLabelList, {}, 'listing link labels')).labels.find((l) => l.name === name || l.otherName === name);
  return found ?? done(expect, admin, R.LinkLabelCreate, { name, ...spec }, `adding the label ${name}`);
}

export const ONE_TO_ONE = { fromKind: 'contact', toKind: 'contact', fromMany: false, toMany: false } as const;

export interface Entry {
  id: string;
  action: string;
  principalKind: string;
  principalId: string;
  onBehalfOf: string | null;
  undoOf: string | null;
  lines: { recordId: string; before: unknown; after: unknown }[];
}

export async function entries(h: Harness, recordIds: string | readonly string[]): Promise<Entry[]> {
  const ids = typeof recordIds === 'string' ? [recordIds] : [...recordIds];
  const { rows } = await h.pools.migrator.query<Entry>(
    `SELECT e.id, e.action, e.principal_kind AS "principalKind", e.principal_id AS "principalId", e.on_behalf_of AS "onBehalfOf",
            e.undo_of AS "undoOf",
            (SELECT json_agg(json_build_object('recordId', l.record_id, 'before', l.before, 'after', l.after) ORDER BY l.line)
               FROM activity_log_lines l WHERE l.account_id = e.account_id AND l.entry_id = e.id) AS lines
     FROM activity_log e
     WHERE EXISTS (SELECT 1 FROM activity_log_lines l WHERE l.account_id = e.account_id AND l.entry_id = e.id AND l.record_id = ANY($1::uuid[]))
     ORDER BY e.at, e.id`,
    [ids],
  );
  return rows.map((row) => ({ ...row, lines: row.lines ?? [] }));
}

export async function lastEntry(h: Harness, recordId: string): Promise<Entry> {
  const all = await entries(h, recordId);
  const last = all.at(-1);
  if (!last) throw new Error(`no Activity log entry about ${recordId}`);
  return last;
}

export async function loggedBy(h: Harness, expect: Expect, recordId: string, who: string, what: string): Promise<Entry> {
  const last = await lastEntry(h, recordId);
  expect.equal({ kind: last.principalKind, id: last.principalId }, { kind: 'user', id: userId(h, who) }, `${what}: the Activity log names ${who}`);
  return last;
}

export async function undoLast(h: Harness, expect: Expect, d: Driver, recordId: string, what: string): Promise<Out<typeof R.ActivityUndo>> {
  const last = await lastEntry(h, recordId);
  const undone = await done(expect, d, R.ActivityUndo, { entryId: last.id }, what);
  const after = await lastEntry(h, recordId);
  expect.equal(after.undoOf, last.id, `${what}: the undo is its own Activity log entry`);
  return undone;
}

export function clock(h: Harness): number {
  return h.clock.now();
}

export async function passTo(h: Harness, when: number): Promise<void> {
  const ms = when - h.clock.now();
  if (ms > 0) await h.clock.advance(ms);
}

export async function addedEarlier(h: Harness, ids: readonly string[], ms: number): Promise<void> {
  const client = await h.pools.migrator.connect();
  try {
    await client.query('BEGIN');
    const linked = await client.query('SELECT 1 FROM record_links WHERE from_id = ANY ($1::uuid[]) OR to_id = ANY ($1::uuid[]) LIMIT 1', [ids]);
    if (linked.rowCount) throw new Error('addedEarlier: a Record with links keeps copies of when it was added; age Records before linking them');
    await client.query('ALTER TABLE records DISABLE TRIGGER records_keep_identity');
    const moved = await client.query('UPDATE records SET created_at = created_at - make_interval(secs => $2::double precision / 1000) WHERE id = ANY ($1::uuid[])', [ids, ms]);
    await client.query('ALTER TABLE records ENABLE TRIGGER records_keep_identity');
    if (moved.rowCount !== ids.length) throw new Error(`addedEarlier: ${moved.rowCount} of ${ids.length} Records found`);
    await client.query('COMMIT');
  } catch (error) {
    await client.query('ROLLBACK').catch(() => undefined);
    throw error;
  } finally {
    client.release();
  }
}

export async function notified(h: Harness, expect: Expect, who: string, recordId: string): Promise<number> {
  const list = await done(expect, rest(h, who), R.NotificationList, {}, `reading ${who}'s Notifications`);
  return list.notifications.filter((n) => n.recordId === recordId).reduce((sum, n) => sum + n.count, 0);
}

export function approvalOf(expect: Expect, outcome: Outcome, what: string): string {
  expect.refused(outcome, 'approval_required', what);
  const id = outcome.ok ? undefined : outcome.error.approval?.id;
  if (!id) throw new Error(`${what}: no approval id in ${JSON.stringify(outcome)}`);
  return id;
}

export async function approve(h: Harness, expect: Expect, approvalId: string, who = ADMIN): Promise<void> {
  const decided = await done(expect, rest(h, who), R.ApprovalDecide, { id: approvalId, decision: 'approve' }, `${who} approving`);
  expect.equal(decided.status, 'approved', 'the approval is approved');
}

export type Job = Out<typeof R.BulkGet>;

export async function waitJob(expect: Expect, d: Driver, id: string, until: (job: Job) => boolean = (job) => job.status === 'finished'): Promise<Job> {
  return poll(async () => {
    const job = await done(expect, d, R.BulkGet, { id, results: true }, 'reading the bulk job');
    return until(job) ? job : null;
  }, 'the bulk job');
}

export async function runBulk(expect: Expect, d: Driver, input: In<typeof R.BulkStart>, what: string): Promise<Job> {
  const job = await done(expect, d, R.BulkStart, input, what);
  return waitJob(expect, d, job.id);
}

export const PDF = Buffer.from('%PDF-1.4\n1 0 obj<<>>endobj\ntrailer<<>>\n%%EOF\n').toString('base64');
export const HTML = Buffer.from('<!doctype html><script>alert(1)</script>').toString('base64');
export const SVG = Buffer.from('<svg xmlns="http://www.w3.org/2000/svg"><script>alert(1)</script></svg>').toString('base64');
export function tooBig(): string {
  return Buffer.alloc(R.FILE_SIZE_LIMIT_BYTES + 1, 0x20).toString('base64');
}

export async function open(h: Harness, url: string): Promise<Response> {
  return h.fetch(url, { method: 'GET', headers: {} });
}

export async function checkLink(h: Harness, expect: Expect, link: Out<typeof R.FileLink>, what: string): Promise<Response> {
  const host = new URL(link.url).host;
  expect.ok(!h.world.brands.some((brand) => brand.host === host), `${what}: the link is on the file domain, not ${host}`);
  const life = (Date.parse(link.expiresAt) - clock(h)) / 1000;
  expect.ok(life > 0 && life <= R.FILE_LINK_MAX_SECONDS, `${what}: the link is short-lived (${life}s)`);
  const response = await open(h, link.url);
  expect.equal(response.status, 200, `${what}: the link opens`);
  return response;
}

export function downloads(expect: Expect, response: Response, what: string): void {
  expect.ok(/^attachment/i.test(response.headers.get('content-disposition') ?? ''), `${what}: served as an attachment`);
  expect.equal(response.headers.get('x-content-type-options'), 'nosniff', `${what}: no sniffing`);
}

export const MISSING = '0190a4b2-7c3d-7e4f-8a5b-6c7d8e9f0a1b';

export function waitsOn(...ids: string[]): string {
  return `needs ${ids.join(' and ')}, whose tool contracts that list's acceptance session pins; bind it there or once they exist`;
}
export const LIVE_AGENT_STAGE4 =
  "needs a Live AI agent made, run or replying through the ai list's tools (ai.live-agent.*), which are not built; h.liveAgent stands in only for an agent calling tools";
export const NO_OPS_QUEUE = "reads our operations queue (unknown outcomes, failed sends, paused senders) from the operator console, and no tool reads that queue yet";
export const LOAD = 'a load step with millions of Records and a speed budget: it runs on a large test machine, not in the local harness';
export const loadIn = (file: string): string => `${LOAD}: tests/scale/${file} runs it (pnpm check:one tests/scale/${file})`;
export const NO_LIVE = 'a web step: needs an open page to update live without a reload, and apps/web has no live updates yet (a page changes only when it reads again)';

export async function allIds(h: Harness, expect: Expect, filter: Filter, options: { trash?: boolean; who?: string } = {}): Promise<string[]> {
  const ids: string[] = [];
  let cursor: string | undefined;
  for (;;) {
    const page = await done(
      expect,
      rest(h, options.who ?? OWNER),
      C.ContactList,
      { filter, limit: 500, ...(options.trash ? { trash: true } : {}), ...(cursor ? { cursor } : {}) },
      'listing Contacts',
    );
    ids.push(...page.contacts.map((c) => c.id));
    if (!page.cursor) return ids;
    cursor = page.cursor;
  }
}

export async function tagSet(h: Harness, expect: Expect, n: number, name: string, make: (i: number) => Partial<In<typeof C.ContactCreate>> = () => ({})) {
  const filter: Filter = { field: 'tags', op: 'is', value: name };
  const existing = await allIds(h, expect, filter);
  if (existing.length === n) return { ids: existing, tag: name, filter };
  if (existing.length) throw new Error(`the set ${name} holds ${existing.length} Contacts, not ${n}`);
  return { ids: await many(h, expect, n, make, 'Acme', [name]), tag: name, filter };
}

export function csvRows(text: string): string[][] {
  return text
    .trim()
    .split(/\r?\n/)
    .map((line) => line.split(','));
}
