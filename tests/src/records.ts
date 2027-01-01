// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { DEFAULT_FILE_ORIGIN, fileLinks, fileServer, postgresFileStore } from '@mados/records';
import { ROLE_ACTIONS, type RoleAction } from '@mados/tools';
import { newId } from '@mados/shared';
import { boot, defaultTools, type BootOptions, type Driver, type Harness, type Outcome } from './index.ts';

export const FILE_SECRET = Buffer.alloc(32, 7);

export function bootRecords(options: Omit<BootOptions, 'tools'> = {}): Promise<Harness> {
  return boot({ tools: defaultTools, ...options, records: { fileSecret: FILE_SECRET, ...options.records } });
}

export function serverAhead(h: Harness, aheadMs: number): { fetch(request: Request): Promise<Response> } {
  const links = fileLinks({ origin: DEFAULT_FILE_ORIGIN, secret: FILE_SECRET, now: () => Date.now() + aheadMs });
  return fileServer({ links, store: postgresFileStore(h.pools.migrator), reader: h.pools.migrator });
}

export const OWNER = 'Owner of Harbor';

export function rest(h: Harness, who: string = OWNER, subAccount: string | null = 'Acme'): Driver {
  return h.as(who, { subAccount }).driver('rest');
}

export function ok<T = Record<string, unknown>>(outcome: Outcome, what: string): T {
  if (!outcome.ok) throw new Error(`${what}: ${JSON.stringify(outcome.error)}`);
  return outcome.data as T;
}

export function code(outcome: Outcome): string {
  return outcome.ok ? 'ok' : outcome.error.code;
}

export async function record(h: Harness, subAccount = 'Acme'): Promise<string> {
  const input = { firstName: 'Record', email: `record-${newId()}@example.com` };
  return ok<{ id: string }>(await rest(h, OWNER, subAccount).call('contacts.create', input), 'adding a Record').id;
}

export async function records(h: Harness, n: number, subAccount = 'Acme'): Promise<string[]> {
  const ids: string[] = [];
  for (let i = 0; i < n; i++) ids.push(await record(h, subAccount));
  return ids;
}

export async function entryOf(h: Harness, action: string, objectId?: string, subAccount = 'Acme'): Promise<string> {
  const { rows } = await h.pools.admin.query<{ id: string }>(
    `SELECT e.id FROM activity_log e WHERE e.sub_account_id = $1 AND e.action = $2
       AND ($3::uuid IS NULL OR EXISTS (SELECT 1 FROM activity_log_lines l WHERE l.account_id = e.account_id AND l.entry_id = e.id AND l.record_id = $3))
     ORDER BY e.at DESC, e.id DESC LIMIT 1`,
    [h.world.subAccount(subAccount).id, action, objectId ?? null],
  );
  const id = rows[0]?.id;
  if (!id) throw new Error(`no ${action} entry`);
  return id;
}

export interface LoggedLine {
  kind: string;
  before: unknown;
  after: unknown;
}

export async function loggedBy(h: Harness, action: string, call: () => Promise<Outcome>): Promise<{ outcome: Outcome; entries: number; lines: LoggedLine[] }> {
  const ids = async () => new Set((await h.pools.admin.query<{ id: string }>('SELECT id FROM activity_log WHERE action = $1', [action])).rows.map((row) => row.id));
  const seen = await ids();
  const outcome = await call();
  const added = [...(await ids())].filter((id) => !seen.has(id));
  const { rows } = await h.pools.admin.query<LoggedLine>('SELECT record_kind AS kind, before, after FROM activity_log_lines WHERE entry_id = ANY ($1::uuid[]) ORDER BY entry_id, line', [added]);
  return { outcome, entries: added.length, lines: rows };
}

export const STAFF_ACTIONS: readonly RoleAction[] = ['view', 'create', 'edit', 'delete', 'export', 'send'];

export interface RoleSpec {
  rights?: Record<string, readonly RoleAction[]>;
  onlyAssigned?: boolean;
  hiddenFields?: readonly string[];
}

let roles = 0;

export async function asRole<T>(h: Harness, who: string, spec: RoleSpec, fn: () => Promise<T>): Promise<T> {
  const owner = await h.tenant(OWNER, null);
  const rights = spec.rights ?? { contacts: STAFF_ACTIONS, notes: STAFF_ACTIONS };
  const role = await h.roles.create(owner, {
    name: `Attack role ${++roles}`,
    rights: Object.fromEntries(Object.entries(rights).map(([module, actions]) => [module, [...actions]])),
    ...(spec.onlyAssigned === undefined ? {} : { onlyAssigned: spec.onlyAssigned }),
    ...(spec.hiddenFields === undefined ? {} : { hiddenFields: [...spec.hiddenFields] }),
  });
  if (!role.id) throw new Error('the Role has no id');
  await h.roles.assign(owner, h.world.user(who).id, { roleId: role.id });
  try {
    return await fn();
  } finally {
    await h.roles.assign(await h.tenant(OWNER, null), h.world.user(who).id, { builtIn: 'user' });
  }
}

export const NO_SETTINGS: RoleSpec = { rights: { contacts: STAFF_ACTIONS, notes: STAFF_ACTIONS } };
export const ALL_RIGHTS = ROLE_ACTIONS;

export async function field(h: Harness, input: Record<string, unknown>): Promise<{ id: string; key: string }> {
  return ok(await rest(h).call('custom-fields.create', { kind: 'contact', ...input }), `adding the field ${String(input['name'])}`);
}

export async function drain(h: Harness, ms = 5_000): Promise<void> {
  const until = Date.now() + ms;
  for (;;) {
    const { rows } = await h.pools.admin.query<{ n: string }>(
      `SELECT count(*) AS n FROM bulk_jobs WHERE status IN ('queued', 'running', 'waiting') AND (next_batch_at IS NULL OR next_batch_at <= now())`,
    );
    if (Number(rows[0]?.n ?? 0) === 0) {
      await new Promise((resolve) => setTimeout(resolve, 60));
      return;
    }
    if (Date.now() > until) throw new Error('bulk jobs are still due');
    await new Promise((resolve) => setTimeout(resolve, 25));
  }
}

export async function dueNow(h: Harness, jobId: string): Promise<void> {
  await h.pools.admin.query('UPDATE bulk_jobs SET next_batch_at = now() WHERE id = $1', [jobId]);
}

export interface JobResult {
  status: string;
  done: number;
  failed: number;
  notStarted: number;
  results?: { recordId: string; outcome: string; reason: string | null }[];
}

export async function job(d: Driver, id: string): Promise<JobResult> {
  return ok<JobResult>(await d.call('records.bulk.get', { id, results: true }), 'reading the bulk job');
}

export async function tagNamesOf(h: Harness, recordId: string): Promise<string[]> {
  const { rows } = await h.pools.admin.query<{ name: string }>(
    'SELECT t.name FROM record_tags rt JOIN tags t ON t.sub_account_id = rt.sub_account_id AND t.id = rt.tag_id WHERE rt.record_id = $1 ORDER BY t.name',
    [recordId],
  );
  return rows.map((row) => row.name);
}

export const b64 = (text: string) => Buffer.from(text).toString('base64');

function must(condition: boolean, message: string): void {
  if (!condition) throw new Error(message);
}

function unknownAt(outcome: Outcome, path: string): boolean {
  return !outcome.ok && outcome.error.code === 'invalid_input' && (outcome.error.fields ?? []).some((f) => f.path === path || f.path.startsWith(`${path}.`));
}

const said = (outcome: Outcome) => (outcome.ok ? 'ok' : JSON.stringify(outcome.error));

let budgets = 0;

export async function hiddenFieldStaysUnknown(h: Harness): Promise<void> {
  const budget = await field(h, { name: `Hidden budget ${++budgets}`, type: 'money' });
  await asRole(h, 'Kim', { hiddenFields: [budget.key] }, async () => {
    for (const d of h.as('Kim', { subAccount: 'Acme' }).drivers) {
      const preview = await d.call('records.bulk.preview', { kind: 'contact', selection: { filter: { field: budget.key, op: 'more_than', value: 10 } }, action: { type: 'tags.add', tags: ['x'] } });
      must(unknownAt(preview, 'selection.filter.field'), `a filter on a hidden field over ${d.surface}: ${said(preview)}`);
      const list = await d.call('records.smart-lists.save', { name: `Rich ${budgets} ${d.surface}`, columns: [budget.key] });
      must(unknownAt(list, 'columns.0'), `a smart list column of a hidden field over ${d.surface}: ${said(list)}`);
      const r = await record(h);
      const update = await d.call('records.bulk.start', { kind: 'contact', selection: { ids: [r] }, action: { type: 'update', field: budget.key, value: 5 } });
      must(unknownAt(update, 'action.field'), `a bulk update of a hidden field over ${d.surface}: ${said(update)}`);
    }
  });
}

export async function activeFilesDownload(h: Harness): Promise<void> {
  const r = await record(h);
  for (const [name, contentType] of [
    ['page.html', 'text/html'],
    ['page.txt', 'TEXT/HTML; charset=utf-8'],
    ['logo.svg', 'image/svg+xml'],
    ['notes.txt', 'application/xhtml+xml'],
    ['run.js', 'text/plain'],
  ] as const) {
    const file = ok<{ id: string }>(await rest(h).call('records.files.upload', { recordId: r, name, contentType, contentBase64: b64('<script>alert(1)</script>') }), 'uploading');
    const { url } = ok<{ url: string }>(await rest(h).call('records.files.link', { fileId: file.id }), 'linking');
    const response = await h.fetch(url, { method: 'GET', headers: {} });
    must(/^attachment/i.test(response.headers.get('content-disposition') ?? ''), `${name} as ${contentType} is served inline`);
    must(response.headers.get('x-content-type-options') === 'nosniff', `${name} as ${contentType} may be sniffed`);
  }
}
