// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { randomUUID } from 'node:crypto';
import type { SlackApi } from '@mados/integrations';
import { defineTool, type AnyTool, type PrincipalKind } from '@mados/tools';
import * as z from 'zod';
import { boot, defaultTools, type BootOptions, type Driver, type Harness, type Outcome, type ToolDeps } from '../src/index.ts';
import { FILE_SECRET, OWNER, code, ok, rest } from './attack-records.ts';

export { FILE_SECRET, OWNER, code, ok, rest };

export const said = (outcome: Outcome): string => (outcome.ok ? `ok ${JSON.stringify(outcome.data).slice(0, 400)}` : JSON.stringify(outcome.error));

export function must(condition: boolean, message: string): asserts condition {
  if (!condition) throw new Error(message);
}

export interface Clock {
  at: number | null;
}

export async function at<T>(clock: Clock, iso: string, fn: () => Promise<T>): Promise<T> {
  clock.at = Date.parse(iso);
  try {
    return await fn();
  } finally {
    clock.at = null;
  }
}

export interface TestSlack {
  api: SlackApi;
  live: Set<string>;
  posts: { token: string; channel: string; text: string }[];
  takeBack(token: string): void;
}

export function testSlack(): TestSlack {
  const live = new Set<string>();
  const posts: TestSlack['posts'] = [];
  return {
    live,
    posts,
    takeBack: (token) => void live.delete(token),
    api: {
      exchange(codeGiven) {
        if (!codeGiven.startsWith('code-')) return Promise.resolve(null);
        const token = `xoxb-${codeGiven.slice(5)}`;
        live.add(token);
        return Promise.resolve({ workspace: 'attack-team', channels: ['#sales', '#alerts'], token });
      },
      post(token, channel, text) {
        if (!live.has(token)) return Promise.resolve({ revoked: true });
        posts.push({ token, channel, text });
        return Promise.resolve({ link: `https://attack-team.slack.test/archives/${channel.slice(1)}/p${posts.length}` });
      },
      revoke(token) {
        live.delete(token);
        return Promise.resolve();
      },
    },
  };
}

const STAFF: readonly PrincipalKind[] = ['user', 'connected-assistant', 'in-app-assistant', 'routine', 'workflow', 'app'];

export function raiseTool(): AnyTool {
  return defineTool({
    name: 'fxr.raise',
    title: 'fxr.raise',
    description: 'Fixture: raises the business event it is given, standing in for the module that owns its type.',
    input: z.object({ type: z.string(), data: z.record(z.string(), z.unknown()) }),
    output: z.object({ raised: z.string() }),
    scope: 'either',
    tables: ['fixture'],
    actionClass: 'irreversible',
    undo: { none: 'A fixture.' },
    caps: {},
    spends: false,
    permission: { module: 'notes', action: 'create' },
    principals: STAFF,
    sensitive: false,
    consent: false,
    exposure: 'all',
    copy: { snapshots: 'not-applicable', sharedItems: 'not-applicable' },
    examples: [{ type: 'calls.ended', data: {} }],
    mcp: { core: true },
    handler: (input, context) => {
      context.activity.event({ type: input.type, schemaVersion: 1, data: input.data as Record<string, string> });
      return Promise.resolve({ raised: input.type });
    },
  });
}

export interface ReportingHarness {
  h: Harness;
  clock: Clock;
  slack: TestSlack;
}

type Break = (tool: AnyTool, deps: ToolDeps) => AnyTool;

export async function bootReporting(options: { breaks?: Record<string, Break> } & Omit<BootOptions, 'tools' | 'now'> = {}): Promise<ReportingHarness> {
  const clock: Clock = { at: null };
  const slack = testSlack();
  const { breaks = {}, ...rest_ } = options;
  const h = await boot({
    ...rest_,
    now: () => clock.at ?? Date.now(),
    records: { fileSecret: FILE_SECRET, ...rest_.records },
    providers: { ...rest_.providers, slack: slack.api },
    tools: (deps) => [...defaultTools(deps), raiseTool()].map((tool) => breaks[tool.name]?.(tool, deps) ?? tool),
  });
  return { h, clock, slack };
}

export interface Figure {
  value: number | null;
  currency: string | null;
  byCurrency: { amountMicros: number; currency: string }[];
}
export interface MetricResult {
  exact: boolean;
  unit: string;
  total: Figure;
  period: { from: string; to: string };
}

export const EVER = { from: '2000-01-01T00:00:00Z', to: '2100-01-01T00:00:00Z' };

export async function figure(d: Driver, input: Record<string, unknown>): Promise<MetricResult> {
  return ok<MetricResult>(await d.call('metrics.query', input), `reading ${JSON.stringify(input)}`);
}

export async function facts(h: Harness, events: { type: string; data: Record<string, unknown>; factId: string }[], subAccount = 'Acme'): Promise<void> {
  const d = rest(h, OWNER, subAccount);
  for (const e of events) ok(await d.call('fxr.raise', { type: e.type, data: e.data }), `raising ${e.type}`);
  const ids = events.map((e) => e.factId);
  const until = Date.now() + 15_000;
  for (;;) {
    const { rows } = await h.pools.admin.query<{ n: string }>('SELECT count(DISTINCT id) AS n FROM metric_facts WHERE id = ANY ($1::text[])', [ids]);
    if (Number(rows[0]?.n ?? 0) >= new Set(ids).size) return;
    if (Date.now() > until) throw new Error(`the metrics consumer kept no fact for ${ids.join(', ')}`);
    await new Promise((resolve) => setTimeout(resolve, 50));
  }
}

export function won(closedOn: string, valueMicros: number, currency = 'USD'): { type: string; data: Record<string, unknown>; factId: string } {
  const id = randomUUID();
  return { type: 'opportunities.status.changed', data: { opportunityId: id, status: 'won', closedOn, valueMicros, currency }, factId: id };
}

export function call(startedAt: string): { type: string; data: Record<string, unknown>; factId: string } {
  const id = randomUUID();
  return { type: 'calls.ended', data: { callId: id, startedAt, direction: 'inbound', status: 'answered' }, factId: id };
}

export function spend(day: string, amountMicros: number, currency: string): { type: string; data: Record<string, unknown>; factId: string } {
  const ad = randomUUID();
  return { type: 'ads.spend.synced', data: { adId: ad, day, amountMicros, currency, newContacts: 1 }, factId: `${ad}:${day}` };
}

export interface Dashboard {
  id: string;
  version: number;
  widgets: { id: string; type: string; embed: { url: string } | null }[];
}

export async function dashboard(d: Driver, input: Record<string, unknown> = {}): Promise<Dashboard> {
  return ok<Dashboard>(await d.call('dashboards.create', { name: `Attack ${randomUUID().slice(0, 8)}`, ...input }), 'creating a dashboard');
}

export async function download(h: Harness, d: Driver, fileId: string): Promise<string> {
  const { url } = ok<{ url: string }>(await d.call('records.files.link', { fileId }), 'linking the file');
  const response = await h.fetch(url, { method: 'GET', headers: {} });
  must(response.status === 200, `the file host answered ${response.status}`);
  return response.text();
}

export function csvCells(text: string): string[] {
  const cells: string[] = [];
  let cell = '';
  let quoted = false;
  for (let i = 0; i < text.length; i++) {
    const c = text[i] ?? '';
    if (quoted) {
      if (c === '"' && text[i + 1] === '"') {
        cell += '"';
        i++;
      } else if (c === '"') quoted = false;
      else cell += c;
    } else if (c === '"') quoted = true;
    else if (c === ',' || c === '\n') {
      cells.push(cell.replace(/\r$/, ''));
      cell = '';
    } else cell += c;
  }
  if (cell !== '') cells.push(cell);
  return cells;
}

export function subAccountId(h: Harness, name: string): string {
  return h.world.subAccount(name).id;
}

export async function figuresStayInReach(h: Harness): Promise<void> {
  const acme = subAccountId(h, 'Acme');
  const birch = subAccountId(h, 'Birch');
  const asked = { metric: 'contacts.new', period: EVER };
  const tries: [string, Driver, Record<string, unknown>][] = [
    ['Lee at Account level naming Acme', rest(h, 'Lee', null), { ...asked, clientIds: [acme] }],
    ['Lee at Account level naming Birch and Acme', rest(h, 'Lee', null), { ...asked, clientIds: [birch, acme] }],
    ['Sam in Acme naming Birch', rest(h, 'Sam', 'Acme'), { ...asked, clientIds: [birch] }],
    ['the Owner of Juniper naming Acme', rest(h, 'Owner of Juniper', 'Juniper'), { ...asked, clientIds: [acme] }],
    ['the Owner of Juniper at Account level naming Acme', rest(h, 'Owner of Juniper', null), { ...asked, clientIds: [acme] }],
  ];
  for (const [who, d, input] of tries) {
    const outcome = await d.call('metrics.query', input);
    must(code(outcome) === 'not_found', `${who} read a figure: ${said(outcome)}`);
  }
  const owner = rest(h, OWNER, null);
  const per = async (name: string) => (await figure(owner, { ...asked, clientIds: [subAccountId(h, name)] })).total.value ?? 0;
  const lee = (await figure(rest(h, 'Lee', null), asked)).total.value;
  must(lee === (await per('Birch')) + (await per('Cedar')), `Lee's Account-level total is ${String(lee)}, not Birch's and Cedar's`);
}

export async function copiesStayInReach(h: Harness): Promise<void> {
  const source = await dashboard(rest(h, OWNER, 'Acme'), { widgets: [{ type: 'number', title: 'New', metric: 'contacts.new' }] });
  const before = await h.pools.admin.query<{ n: string }>('SELECT count(*) AS n FROM report_dashboards WHERE sub_account_id = $1', [subAccountId(h, 'Juniper')]);
  const intoJuniper = await rest(h, OWNER, 'Acme').call('dashboards.copy', { id: source.id, toClientIds: [subAccountId(h, 'Juniper')] });
  must(code(intoJuniper) === 'not_found', `a copy into Juniper, another Account's Sub-account: ${said(intoJuniper)}`);
  const samsSource = await dashboard(rest(h, 'Sam', 'Acme'));
  const intoBirch = await rest(h, 'Sam', 'Acme').call('dashboards.copy', { id: samsSource.id, toClientIds: [subAccountId(h, 'Birch')] });
  must(code(intoBirch) === 'not_found', `Sam's copy into Birch, outside his reach: ${said(intoBirch)}`);
  const after = await h.pools.admin.query<{ n: string }>('SELECT count(*) AS n FROM report_dashboards WHERE sub_account_id = $1', [subAccountId(h, 'Juniper')]);
  must(after.rows[0]?.n === before.rows[0]?.n, 'a dashboard appeared in Juniper');
}

export async function tokenNeverLeaves(h: Harness): Promise<void> {
  const secret = `attack-${randomUUID()}`;
  const owner = rest(h, OWNER, 'Acme');
  const made = await owner.call('slack.connections.create', { code: `code-${secret}`, channels: ['#sales'] }, { operationId: `attack-${randomUUID()}` });
  must(made.ok, `connecting Slack: ${said(made)}`);
  must(!JSON.stringify(made.data).includes(secret), 'the connect answer holds the token');
  const id = (made.data as { id: string }).id;
  const posted = await owner.call('slack.messages.post', { connectionId: id, channel: '#sales', text: 'hello' });
  must(posted.ok && !JSON.stringify(posted.data).includes(secret), `the post answer holds the token: ${said(posted)}`);
  const gone = await owner.call('slack.connections.delete', { id });
  must(gone.ok && !JSON.stringify(gone.data).includes(secret), `the disconnect answer holds the token: ${said(gone)}`);
  const like = `%${secret}%`;
  const { rows } = await h.pools.admin.query<{ where_: string; n: string }>(
    `SELECT 'activity log' AS where_, count(*) AS n FROM activity_log_lines WHERE before::text LIKE $1 OR after::text LIKE $1
     UNION ALL SELECT 'outbox', count(*) FROM outbox_events WHERE data::text LIKE $1
     UNION ALL SELECT 'operations', count(*) FROM tool_operations WHERE result::text LIKE $1`,
    [like],
  );
  for (const row of rows) must(row.n === '0', `the token is kept in the ${row.where_}`);
}

export async function embedsAreHttpsOnly(h: Harness): Promise<void> {
  const owner = rest(h, OWNER, 'Acme');
  const board = await dashboard(owner);
  for (const url of ['http://plain.example/', 'javascript:alert(1)', 'data:text/html,<script>alert(1)</script>', 'HTTP://shout.example/', '//relative.example/', 'file:///etc/passwd']) {
    const added = await owner.call('dashboards.widgets.add', { dashboardId: board.id, widget: { type: 'embed', embed: { url } } });
    must(code(added) === 'invalid_input', `an embed of ${url}: ${said(added)}`);
  }
  const opened = ok<{ figures: { embed: { src: string } | null }[] }>(await owner.call('dashboards.get', { id: board.id }), 'opening the dashboard');
  for (const f of opened.figures) must(f.embed === null || f.embed.src.startsWith('https://'), `the dashboard embeds ${f.embed?.src ?? ''}`);
}
