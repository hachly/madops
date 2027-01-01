// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: MIT

import assert from 'node:assert/strict';
import { after, before, test } from 'node:test';
import { Make, app, code, type Field } from './make.ts';

type Json = Record<string, unknown>;

const server = process.env['MADOPS_URL'] ?? '';
const apiKey = process.env['MADOPS_API_KEY'] ?? '';
const subAccountId = process.env['MADOPS_SUB_ACCOUNT_ID'] ?? '';
if (!server || !apiKey) throw new Error('Set MADOPS_URL and MADOPS_API_KEY.');

const ADDRESS = 'https://api.chtly.com';
const run = Date.now().toString(36);
const make = new Make(ADDRESS, server);
const tried = new Set<string>();

let connection: Json;
let contact: Json;
let stages: { value: string }[];
let pipelineId: string;

const labels = (fields: Field[]): Set<string> => new Set(fields.map((field) => field.name));

function fitsInterface(name: string, bundle: unknown): void {
  const known = labels(code('module', name, 'interface') as Field[]);
  const missing = [...known].filter((field) => !(field in (bundle as Json)));
  assert.ok(missing.length < known.size, `${name} answered none of the fields it promises`);
  if (missing.length > 0) console.log(`${name}: this answer has no ${missing.join(', ')}`);
}

async function all(name: string, parameters: Json): Promise<Json[]> {
  const bundles = (await make.run('module', name, connection, parameters)) as Json[];
  for (const bundle of bundles) fitsInterface(name, bundle);
  tried.add(name);
  return bundles;
}

async function one(name: string, parameters: Json): Promise<Json> {
  const [bundle] = await all(name, parameters);
  assert.ok(bundle, `${name} returned nothing`);
  return bundle;
}

const call = (parameters: Json): Promise<Json> => one('makeApiCall', { headers: [{ key: 'Content-Type', value: 'application/json' }], ...parameters });

before(async () => {
  connection = await make.connect({ apiKey, subAccountId });
  contact = ((await one('createOrUpdateContact', { email: `ada.${run}@example.com`, firstName: 'Ada', lastName: 'Example', tags: [`make-${run}`] }))['contact']) as Json;
  const [pipeline] = (await make.run('rpc', 'listPipelines', connection, {})) as { value: string }[];
  assert.ok(pipeline, 'the test Sub-account has no pipeline');
  pipelineId = pipeline.value;
  stages = (await make.run('rpc', 'listStages', connection, { pipelineId })) as { value: string }[];
});

after(() => {
  assert.deepEqual(Object.keys(app.components.module).filter((name) => !tried.has(name)), [], 'every module was tried');
  assert.ok(!make.log.join('\n').includes(apiKey), 'the API key is in the log');
  assert.ok(!make.log.join('\n').includes('whsec_'), 'a signing secret is in the log');
});

void test('the connection names the Account', () => {
  assert.ok(connection['label']);
});

void test('a bad connection says what is wrong', async () => {
  const wrong = 'psk_wrong_example_key';
  await assert.rejects(make.connect({ apiKey: wrong }), /madOps refused the API key/);
  assert.ok(!make.log.join('\n').includes(wrong));
  await assert.rejects(make.connect({ apiKey, subAccountId: '01890a5d-ac96-774b-bcce-b302099a8057' }), /Sub-account/);
});

void test('Contacts: update, get, find and list by page', async () => {
  const again = await one('createOrUpdateContact', { email: contact['email'], city: 'Paris', phone: '' });
  assert.equal(again['result'], 'updated');
  const found = await one('getContact', { contactId: contact['id'] });
  assert.deepEqual([found['firstName'], found['city']], ['Ada', 'Paris']);
  assert.deepEqual((await all('listContacts', { findBy: 'email', email: contact['email'], limit: 10 })).map((c) => c['id']), [contact['id']]);
  assert.deepEqual(await all('listContacts', { findBy: 'email', email: `no"body.${run}@example.com`, limit: 10 }), []);
  assert.equal((await all('listContacts', { findBy: 'filter', filter: JSON.stringify({ field: 'email', op: 'contains', value: run }), limit: 10 })).length, 1);

  const number = `+1${['202', '212', '303', '312', '404', '415', '512', '617'][Math.floor(Math.random() * 8)]}55501${String(Math.floor(Math.random() * 100)).padStart(2, '0')}`;
  const other = (await one('createOrUpdateContact', { phone: number, fields: [] }))['contact'] as Json;
  assert.ok((await all('listContacts', { findBy: 'phone', phone: number, limit: 10 })).some((c) => c['id'] === other['id']));
});

void test('lists follow the cursor to the limit', async () => {
  for (let n = 0; n < 5; n++) await one('createOrUpdateContact', { email: `page${n}.${run}@example.com`, firstName: 'Page' });
  const start = make.sent.length;
  const filter = JSON.stringify({ field: 'email', op: 'contains', value: `.${run}@example.com` });
  const five = (await make.run('module', 'listContacts', connection, { findBy: 'filter', filter, limit: 5 }, 2)) as Json[];
  assert.equal(new Set(five.map((c) => c['id'])).size, 5);
  const urls = make.sent.slice(start).map((sent) => new URL(sent.url));
  assert.deepEqual(urls.map((url) => url.searchParams.has('cursor')), [false, true, true]);
});

void test('Opportunities: create and move', async () => {
  const [first, second] = stages;
  assert.ok(first && second, 'the pipeline needs two stages');
  const [owner] = (await make.run('rpc', 'listUsers', connection, {})) as { value: string; label: string }[];
  assert.ok(owner?.label);
  const made = await one('createOpportunity', { name: 'New website', contactId: contact['id'], pipelineId, stageId: first.value, value: 750.5, expectedCloseDate: '2027-02-28' });
  assert.equal((made['value'] as Json)['amountMicros'], 750_500_000);
  const moved = await one('moveOpportunity', { opportunityId: made['id'], pipelineId, stageId: second.value });
  assert.equal(moved['stageId'], second.value);
});

void test('Tasks, notes and tags', async () => {
  const task = await one('createTask', { title: 'Call Ada back', dueAt: '2027-01-15T10:00:00.000Z', priority: 'high', recordIds: [contact['id']] });
  assert.deepEqual([task['title'], task['dueAt'], task['recordIds']], ['Call Ada back', '2027-01-15T10:00:00.000Z', [contact['id']]]);
  assert.equal((await one('createTask', { title: 'No date' }))['dueAt'], null);
  assert.equal((await one('addNote', { recordId: contact['id'], body: 'Sent the quote.' }))['body'], 'Sent the quote.');
  const { tags } = (await one('addTags', { contactId: contact['id'], tags: ['vip'] })) as { tags: { name: string }[] };
  assert.deepEqual(tags.map((tag) => tag.name).sort(), [`make-${run}`, 'vip']);
});

void test('one message goes out once, however often the scenario runs again', async () => {
  const message = { contactId: contact['id'], channel: 'email', subject: 'Hello', body: 'Your order is ready.', operationId: `event ${run}` };
  const sent = await one('sendMessage', message);
  assert.ok(sent['status']);
  assert.equal((await one('sendMessage', message))['id'], sent['id']);
  await assert.rejects(one('sendMessage', { ...message, body: 'Another text.' }), /already used/);
  assert.notEqual((await one('sendMessage', { ...message, operationId: '' }))['id'], sent['id']);
  assert.ok((await one('sendMessage', { contactId: contact['id'], channel: 'email', subject: 'Hello', body: 'Plain', html: '<p>Rich</p>' }))['id']);
});

void test('appointments', async () => {
  const calendars = (await make.run('rpc', 'listCalendars', connection, {})) as { value: string }[];
  const found = await all('listAppointments', { show: 'all', limit: 5 });
  assert.ok(found.length > 0, 'the test Sub-account has no appointments');
  assert.ok((await all('listAppointments', { show: 'all', calendarIds: calendars.map((c) => c.value), from: '2020-01-01', to: '2030-12-31', limit: 5 })).length > 0);
  assert.deepEqual(await all('listAppointments', { show: 'all', contactId: contact['id'], limit: 5 }), []);
  const paged = (await make.run('module', 'listAppointments', connection, { show: 'all', limit: 3 }, 1)) as Json[];
  assert.equal(paged.length, Math.min(found.length, 3));
});

void test('an error shows what madOps says', async () => {
  await assert.rejects(make.run('module', 'getContact', connection, { contactId: '01890a5d-ac96-774b-bcce-b302099a8057' }), (error: Error) => {
    console.log(`An unknown Contact: ${error.message}`);
    return /not found|no Contact/i.test(error.message);
  });
  await assert.rejects(make.run('module', 'createOrUpdateContact', connection, { email: 'not an email' }), (error: Error) => {
    console.log(`A bad email: ${error.message}`);
    return /not a valid email/.test(error.message);
  });
});

void test('Make an API Call stays at madOps', async () => {
  const listed = await call({ url: 'contacts/list', method: 'GET', qs: [{ key: 'limit', value: '1' }] });
  assert.equal(listed['statusCode'], 200);
  const made = await call({ url: '/tasks/create', method: 'POST', body: JSON.stringify({ title: 'From an API call' }) });
  assert.equal(made['statusCode'], 200);
  const start = make.sent.length;
  const attempts = ['https://other.example/x', '//other.example/x', '///other.example', '\\\\other.example', '@other.example/x', ':1@other.example', '.other.example', '../../other.example', '%2e%2e/%2f%2fother.example', '?x=https://other.example', '#@other.example', '\t//other.example', 'http:other.example', ''];
  for (const url of attempts) await call({ url, method: 'GET' }).catch((error: Error) => assert.doesNotMatch(error.message, /not the address/, url));
  assert.equal(make.sent.length, start + attempts.length);
  for (const sent of make.sent) assert.equal(new URL(sent.url).origin, ADDRESS);
});

const HOOKS: [trigger: string, hook: string][] = Object.entries(app.components.module).flatMap(([name, module]) => (module.webhook ? [[name, module.webhook] as [string, string]] : []));

async function subscriptions(): Promise<string[]> {
  const { body } = (await call({ url: 'webhooks/subscriptions/list', method: 'GET' })) as { body: { data: { subscriptions: { id: string }[] } } };
  return body.data.subscriptions.map((one) => one.id);
}

void test('triggers: switched on they subscribe, switched off they are gone', async () => {
  const events: string[] = [];
  for (const [trigger, hook] of HOOKS) {
    const [choice] = code('webhook', hook, 'params') as { default: string[]; options: { value: string }[] }[];
    const offered = choice?.options.map((option) => option.value) ?? [];
    assert.deepEqual(choice?.default, offered.slice(0, 1));
    events.push(...offered);
    const kept = await make.attach(hook, connection, { events: offered }, `https://hook.example.com/${hook}-${run}`);
    assert.ok(kept['subscriptionId']);
    assert.deepEqual(Object.keys(kept).sort(), ['subscriptionId', 'url']);
    assert.ok((await subscriptions()).includes(kept['subscriptionId'] as string));
    await make.detach(hook, connection, kept);
    assert.ok(!(await subscriptions()).includes(kept['subscriptionId'] as string));

    const sample = code('module', trigger, 'samples') as Json;
    assert.deepEqual(make.receive(hook, sample), [sample]);
    assert.deepEqual(make.receive(hook, {}), []);
    tried.add(trigger);
  }
  assert.equal(events.length, 16);
  assert.equal(new Set(events).size, 16);
});

void test('every sample has only the fields its module promises', () => {
  const check = (where: string, fields: Field[], sample: Json): void => {
    const known = new Map(fields.map((field) => [field.name, field]));
    for (const [key, value] of Object.entries(sample)) {
      const field = known.get(key);
      assert.ok(field, `${where}.${key} is not in the interface`);
      if (!Array.isArray(field.spec) || value === null) continue;
      for (const inner of Array.isArray(value) ? (value as Json[]) : [value as Json]) check(`${where}.${key}`, field.spec, inner);
    }
  };
  for (const name of Object.keys(app.components.module)) check(name, code('module', name, 'interface') as Field[], code('module', name, 'samples') as Json);
});
