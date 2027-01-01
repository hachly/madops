// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: MIT

import { randomUUID } from 'node:crypto';
import { ACTIONS, API, CONNECTION, HEADERS, LISTS, SUBSCRIBE, TRIGGERS, UNSUBSCRIBE, VALIDATOR, fill, type Action, type Json, type Request } from './app.ts';

const env = (name: string): string => {
  const value = process.env[name];
  if (!value) throw new Error(`Set ${name}.`);
  return value;
};

type Values = { [name: string]: string };
const run = randomUUID();
const server = env('MADOPS_URL').replace(/\/+$/, '');
const connection: Values = {
  api_key: env('MADOPS_KEY'),
  sub_account_id: process.env['MADOPS_SUB_ACCOUNT'] ?? '',
};
const hook = process.env['MADOPS_HOOK'] ?? `https://hooks.example/${run}`;

function body(template: Json, values: Values, leaveOut: Set<string>): Json | undefined {
  if (typeof template === 'string') {
    const [, only, number] = /^\{\{(\w+)(:number)?\}\}$/.exec(template) ?? [];
    if (only !== undefined && leaveOut.has(only) && !values[only]) return undefined;
    return only !== undefined && number ? Number(values[only]) : fill(template, values);
  }
  if (Array.isArray(template)) return template.map((item) => body(item, values, leaveOut)).filter((item) => item !== undefined);
  if (template === null || typeof template !== 'object') return template;
  const entries = Object.entries(template).flatMap(([key, item]) => {
    const value = body(item, values, leaveOut);
    return value === undefined ? [] : [[key, value] as const];
  });
  return entries.length === 0 && Object.keys(template).length > 0 ? undefined : Object.fromEntries(entries);
}

interface Answer {
  status: number;
  json: { data?: unknown; error?: { code?: string; message?: string } } | null;
}

async function send(asked: Request, own: Values, leaveOut = new Set<string>()): Promise<Answer> {
  const values: Values = { ...connection, vendor: 'try', ...own };
  const headers: Values = {};
  for (const [name, value] of Object.entries({ ...HEADERS, ...(asked.body ? { 'Content-Type': 'application/json' } : {}), ...asked.headers })) {
    if (name === 'Sub-Account-Id' && values['sub_account_id'] === '') continue;
    headers[name] = fill(value, values);
  }
  const response = await fetch(fill(asked.url, values).replace(API, server), {
    method: asked.method,
    headers,
    ...(asked.body ? { body: JSON.stringify(body(asked.body, values, leaveOut)) } : {}),
  });
  const text = await response.text();
  try {
    return { status: response.status, json: JSON.parse(text) as Answer['json'] };
  } catch {
    return { status: response.status, json: null };
  }
}

const at = (from: unknown, path: string): unknown =>
  path.split('.').reduce<unknown>((value, key) => (value !== null && typeof value === 'object' ? (value as { [key: string]: unknown })[key] : undefined), from);

const textAt = (from: unknown, path: string): string => {
  const value = at(from, path);
  return typeof value === 'string' ? value : '';
};

let failed = 0;
function check(what: string, ok: boolean, answer?: Answer): void {
  if (!ok) failed++;
  console.log(`${ok ? 'ok  ' : 'FAIL'} ${what}${ok || !answer ? '' : ` (${answer.status}: ${JSON.stringify(answer.json?.error ?? answer.json)?.slice(0, 400)})`}`);
}

async function tryAction(action: Action, given: Values): Promise<Answer> {
  const values = Object.fromEntries(action.fields.map((f) => [f.key, given[f.key] ?? '']));
  const operation_id = `${run}-${randomUUID().slice(0, 8)}`;
  const leaveOut = new Set(action.fields.filter((f) => f.neverBlank).map((f) => f.key));
  const missing = action.fields.filter((f) => f.required && f.key !== 'operation_id' && !values[f.key]);
  if (missing.length > 0) throw new Error(`${action.name}: give ${missing.map((f) => f.key).join(', ')}.`);
  return send(action.request, { ...values, operation_id }, leaveOut);
}

const action = (name: string): Action => {
  const found = ACTIONS.find((a) => a.name === name);
  if (!found) throw new Error(`No action ${name}.`);
  return found;
};

const session = await send(VALIDATOR, {});
check('the connection test accepts the key', session.status === 200 && typeof at(session.json, 'data.principal.id') === 'string', session);
const wrong = await send(VALIDATOR, { api_key: 'psk_wrong' });
check('the connection test refuses a wrong key with 401', wrong.status === 401, wrong);
if (failed > 0) process.exit(1);

const first: Values = {};
for (const [key, list] of Object.entries(LISTS)) {
  const answer = await send(list.request, { pipeline_id: first['pipelines'] ?? '' });
  const items = at(answer.json, list.items);
  const item: unknown = Array.isArray(items) ? items[0] : undefined;
  const value = at(item, list.value);
  check(`${list.name} gives names and ids`, answer.status === 200 && typeof at(item, list.label) === 'string' && typeof value === 'string', answer);
  check(`${list.name} has no further page`, !at(answer.json, 'data.cursor'), answer);
  if (typeof value === 'string') first[key] = value;
}

const upserted = await tryAction(action('Create or Update Contact'), { email: `ada.${run}@example.com` });
const contact_id = textAt(upserted.json, 'data.contact.id');
check('Create or Update Contact with an email alone', upserted.status === 200 && contact_id !== '', upserted);
const full: { [name: string]: Values } = {
  'Create or Update Contact': { email: `ada.${run}@example.com`, phone: '+12025550143', first_name: 'Ada', last_name: 'Example', company_name: 'Example Bakery', source: 'webinar' },
  'Add Tag': { contact_id, tag: 'vip' },
  'Add Note': { contact_id, note: 'Asked for a "quote"\nby phone.' },
  'Create Task': { contact_id, title: 'Call Ada back', description: 'Ada prefers mornings.', due_at: '2027-01-15T09:00:00Z' },
  'Create Opportunity': { contact_id, name: `Website ${run}`, pipeline_id: first['pipelines'] ?? '', stage_id: first['stages'] ?? '', value: '750.50' },
  'Send Message': { contact_id, channel: 'email', subject: 'Your appointment', message: 'See you on Friday at 3 pm.' },
};
for (const a of ACTIONS) {
  const values = full[a.name];
  if (!values) throw new Error(`Give ${a.name} values to try.`);
  const answer = await tryAction(a, values);
  check(`${a.name} with every field`, answer.status === 200, answer);
  const absent = a.output.filter((o) => at(answer.json, o.path) === undefined).map((o) => o.path);
  check(`${a.name} answers every mapped value${absent.length > 0 ? `, not ${absent.join(', ')}` : ''}`, absent.length === 0);
  if (a.name === 'Create or Update Contact') continue;
  const required = Object.fromEntries(a.fields.filter((f) => f.required).map((f) => [f.key, values[f.key] ?? '']));
  if (a.name === 'Create Opportunity') {
    const someone = await tryAction(action('Create or Update Contact'), { email: `bo.${run}@example.com` });
    required['contact_id'] = textAt(someone.json, 'data.contact.id');
  }
  const least = await tryAction(a, required);
  check(`${a.name} with the optional fields empty`, least.status === 200, least);
}

for (const a of ACTIONS)
  for (const f of a.fields.filter((x) => x.neverBlank)) {
    if (f.type === 'number') continue;
    const values = { ...full[a.name], [f.key]: '', operation_id: `${run}-${randomUUID().slice(0, 8)}` };
    const answer = await send(a.request, values);
    check(`${a.name} is refused when ${f.label} arrives empty`, answer.status === 400, answer);
  }
if (CONNECTION.some((f) => f.key === 'sub_account_id' && f.neverBlank)) {
  const answer = await fetch(`${server}/session/get`, { headers: { authorization: `Bearer ${connection['api_key']}`, 'sub-account-id': '' } });
  check('an empty Sub-Account-Id header is refused', answer.status === 401);
}

const note = action('Add Note');
const repeat = { contact_id, note: 'Once only.', operation_id: `${run}-once` };
const [one, two] = [await send(note.request, repeat), await send(note.request, repeat)];
check('a repeated Operation ID answers with the first note and adds no second', one.status === 200 && two.status === 200 && at(one.json, 'data.id') === at(two.json, 'data.id'), two);
const other = await send(note.request, { ...repeat, note: 'Something else.' });
check('the same Operation ID with other content is refused', other.status === 409, other);
const crossed = await send(action('Add Tag').request, { contact_id, tag: 'vip', operation_id: `${run}-once` });
check('another action may use the same Operation ID', crossed.status === 200, crossed);

for (const trigger of TRIGGERS) {
  const made = await send(SUBSCRIBE, { event: trigger.event, webhook_url: hook });
  const webhook_id = at(made.json, 'data.id');
  check(`${trigger.name} attaches its webhook`, made.status === 200 && typeof webhook_id === 'string', made);
  if (typeof webhook_id !== 'string') continue;
  const gone = await send(UNSUBSCRIBE, { webhook_id });
  check(`${trigger.name} removes its webhook`, gone.status === 200, gone);
  const again = await send(UNSUBSCRIBE, { webhook_id });
  check(`${trigger.name} may be told to remove it twice`, again.status === 200, again);
}
const left = await send({ method: 'GET', url: `${API}/webhooks/subscriptions/list` }, {});
const kept = at(left.json, 'data.subscriptions');
check('no webhook is left behind', Array.isArray(kept) && !kept.some((s) => at(s, 'url') === hook), left);

console.log(failed === 0 ? 'Every request works.' : `${failed} failed.`);
process.exitCode = failed === 0 ? 0 : 1;
