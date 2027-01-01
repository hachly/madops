// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: MIT

import { ADDRESS } from './address.ts';
import { ACCESS, callTool, CallError, problemOf, type CallOptions, type Connection, type Problem, type Reply } from './api.ts';
import { holdsEmail, holdsHandle, holdsPhone } from './same.ts';
import { PICKED, RIGHTS, type Client, type Draft, type Found, type Glance, type Picked, type Place, type Requests, type Right, type Saved, type Shape, type Skipped, type Sought } from './messages.ts';

const locked = chrome.storage.local.setAccessLevel?.({ accessLevel: 'TRUSTED_CONTEXTS' });

interface Kept {
  connection: Connection;
  place: Place;
}

let ending = new AbortController();

async function kept(): Promise<Kept | null> {
  await locked;
  return ((await chrome.storage.local.get('madops'))['madops'] as Kept | undefined) ?? null;
}

async function keep(value: Kept): Promise<Place> {
  await locked;
  await chrome.storage.local.set({ madops: value });
  return value.place;
}

async function connection(): Promise<Connection> {
  const held = await kept();
  if (!held) throw new CallError('disconnected', 'madOps is not connected.');
  return held.connection;
}

async function call(tool: string, input: Record<string, unknown>, more: Pick<CallOptions, 'connection'> & Partial<CallOptions>): Promise<Reply> {
  const options: CallOptions = { signal: ending.signal, ...more };
  await options.connection();
  if (!(await chrome.permissions.contains(ACCESS))) throw new CallError('no-access', "Your browser doesn't let the extension reach madOps.");
  return callTool(tool, input, options);
}

interface Session {
  principal?: unknown;
  brand: { name: string } | null;
  subAccountId: string | null;
  country: string | null;
  subAccounts: Client[];
  may: string[];
}

const using = (given: Connection): Pick<CallOptions, 'connection'> => ({ connection: () => Promise.resolve(given) });
const inside = (at: string): Pick<CallOptions, 'connection'> => ({ connection: async () => ({ ...(await connection()), subAccountId: at }) });

async function read(tool: Right | 'session.get' | 'brands.theme.get' | 'clients.list', input: Record<string, unknown>, where: Pick<CallOptions, 'connection'>): Promise<unknown> {
  return (await call(tool, input, where)).data;
}

async function sessionOf(given: Connection): Promise<Session> {
  const session = (await read('session.get', { tools: RIGHTS }, using(given))) as Partial<Session> | null;
  if (!session?.principal) throw new CallError('unreachable', "madOps didn't answer as expected. Try again in a minute.");
  return session as Session;
}

async function listed({ key }: Connection): Promise<Client[]> {
  const all: Client[] = [];
  let cursor: string | null = null;
  do {
    const page = (await read('clients.list', { limit: 100, ...(cursor ? { cursor } : {}) }, using({ key }))) as { clients: Client[]; cursor: string | null };
    all.push(...page.clients.map(({ id, name }) => ({ id, name })));
    cursor = page.cursor;
  } while (cursor && all.length < 2000);
  return all;
}

async function placeOf(given: Connection, session: Session, known: Pick<Place, 'clients' | 'reach'>, before?: Place): Promise<Place> {
  const subAccountId = session.subAccountId ?? given.subAccountId ?? '';
  let accent: string | null;
  try {
    const theme = (await read('brands.theme.get', {}, using(given))) as { colours?: { primary?: string } };
    accent = /^#[0-9a-f]{6}$/i.exec(theme.colours?.primary ?? '')?.[0] ?? null;
  } catch {
    accent = before?.accent ?? null;
  }
  return {
    brand: session.brand?.name ?? 'madOps',
    accent,
    subAccountId,
    clients: known.clients,
    reach: known.reach,
    country: session.country,
    may: RIGHTS.filter((right) => session.may.includes(right)),
    assignee: before?.subAccountId === subAccountId ? before.assignee : null,
  };
}

async function standing(given: Connection): Promise<Session | null> {
  try {
    return await sessionOf(given);
  } catch (error) {
    if (error instanceof CallError && error.code === 'not_found') return null;
    throw error;
  }
}

async function connect({ key, subAccountId: wanted, name }: Requests['connect']['ask']): Promise<Requests['connect']['answer']> {
  const given: Connection = { key: key.trim() };
  const session = await standing(given);
  const own = session?.subAccountId;
  if (own) {
    if (wanted && wanted !== own) throw new CallError('refused', 'This key was made in another Sub-account than the one in your link.');
    const called = session.subAccounts.find((client) => client.id === own)?.name ?? name?.trim();
    if (!called) return { need: 'name' };
    const connected = { ...given, subAccountId: own };
    return keep({ connection: connected, place: await placeOf(connected, session, { clients: [{ id: own, name: called }], reach: 'one' }) });
  }
  const clients = session ? (session.subAccounts.length > 0 ? session.subAccounts.map(({ id, name: called }) => ({ id, name: called })) : await listed(given)) : [];
  if (session && clients.length === 0) throw new CallError('refused', 'This key reaches no Sub-account yet.');
  const chosen = wanted ?? (clients.length === 1 ? clients[0]?.id : undefined);
  if (!chosen) return session ? { choose: clients } : { need: 'client' };
  const known = clients.find((client) => client.id === chosen);
  if (session && !known) throw new CallError('refused', "This key doesn't reach the Sub-account in your link.");
  if (!known && !name?.trim()) return { need: 'client' };
  return enter({ ...given, subAccountId: chosen }, { clients: session ? clients : [{ id: chosen, name: name?.trim() ?? '' }], reach: session ? 'all' : 'some' });
}

async function enter(given: Connection, known: Pick<Place, 'clients' | 'reach'>): Promise<Place> {
  try {
    return await keep({ connection: given, place: await placeOf(given, await sessionOf(given), known) });
  } catch (error) {
    if (error instanceof CallError && error.code === 'not_found') throw new CallError('refused', "This key doesn't reach that Sub-account.");
    throw error;
  }
}

async function refresh(): Promise<Place> {
  const held = await kept();
  if (!held) throw new CallError('disconnected', 'madOps is not connected.');
  const place = await placeOf(held.connection, await sessionOf(held.connection), held.place, held.place);
  const now = await kept();
  if (now?.connection.key !== held.connection.key) throw new CallError('disconnected', 'madOps was disconnected.');
  if (now.connection.subAccountId !== held.connection.subAccountId) return now.place;
  return keep({ ...now, place: { ...place, clients: now.place.clients, assignee: now.place.assignee } });
}

async function disconnect(): Promise<null> {
  ending.abort();
  ending = new AbortController();
  await chrome.storage.local.remove('madops');
  await chrome.storage.session.remove('draft');
  await chrome.storage.session.remove(SENT);
  return null;
}

interface ValueOut {
  value: string;
  label?: string | null;
  primary?: boolean;
}

interface ContactOut {
  id: string;
  version: number;
  firstName?: string | null;
  lastName?: string | null;
  email?: string | null;
  phone?: string | null;
  emails?: ValueOut[];
  phones?: ValueOut[];
  handles?: { channel: string; value: string }[];
  city?: string | null;
  companyName?: string | null;
  fields?: Record<string, unknown>;
  tags?: { name: string }[];
  ownerId?: string | null;
}

function foundOf(contact: ContactOut, at: string): Found {
  const emails = (contact.emails ?? []).map((e) => e.value);
  const phones = (contact.phones ?? []).map((p) => p.value);
  const [firstName, lastName] = [contact.firstName ?? '', contact.lastName ?? ''];
  return {
    id: contact.id,
    firstName,
    lastName,
    name: `${firstName} ${lastName}`.trim() || contact.email || contact.phone || 'Unnamed Contact',
    emails: contact.email ? [contact.email, ...emails.filter((e) => e !== contact.email)] : emails,
    phones: contact.phone ? [contact.phone, ...phones.filter((p) => p !== contact.phone)] : phones,
    handles: (contact.handles ?? []).map(({ channel, value }) => ({ channel, value })),
    company: contact.companyName ?? '',
    city: contact.city ?? '',
    filled: Object.entries(contact.fields ?? {}).flatMap(([key, value]) => (value === null || value === '' ? [] : [key])),
    tags: (contact.tags ?? []).map((tag) => tag.name),
    ownerId: contact.ownerId ?? null,
    url: `${ADDRESS}/s/${at}/contacts/${contact.id}`,
  };
}

function sought({ email, phone, handle }: Sought): object[] {
  const digits = phone.replace(/\D/g, '');
  const any: object[] = [];
  if (email) any.push({ field: 'email', op: 'is', value: email });
  if (phone.startsWith('+')) any.push({ field: 'phone', op: 'is', value: `+${digits}` });
  else if (digits.length >= 7) any.push({ field: 'phone', op: 'contains', value: digits.replace(/^0+/, '') });
  if (handle) any.push({ field: 'channelUsername', op: 'is', value: handle.value });
  return any;
}

const holds = (contact: Found, { email, phone, handle }: Sought): boolean => holdsEmail(contact, email) || holdsPhone(contact, phone) || holdsHandle(contact, handle);

async function search(at: string, any: object[], limit: number, how: 'any' | 'all' = 'any'): Promise<Found[]> {
  if (any.length === 0) return [];
  const { contacts } = (await read('contacts.list', { filter: { [how]: any }, limit }, inside(at))) as { contacts: ContactOut[] };
  return contacts.map((contact) => foundOf(contact, at));
}

async function find({ at, name, ...person }: Requests['find']['ask']): Promise<Requests['find']['answer']> {
  const found = (await search(at, sought(person), 5)).filter((contact) => holds(contact, person));
  if (found.length > 0 || !name?.firstName) return { found, alike: [] };
  const is = (field: string, value: string): object => ({ field, op: 'is', value });
  const { firstName, lastName, business } = name;
  const alike = await (business ? search(at, [is('firstName', firstName), is('companyName', firstName)], 3) : search(at, [is('firstName', firstName), ...(lastName ? [is('lastName', lastName)] : [])], 3, 'all'));
  return { found, alike };
}

async function findEach({ at, people: all }: Requests['findEach']['ask']): Promise<(Found | null)[]> {
  const found = await search(at, all.flatMap(sought), 200);
  return all.map((person) => found.find((contact) => holds(contact, person)) ?? null);
}

async function glance({ at, contact }: Requests['glance']['ask']): Promise<Glance> {
  const may = (await kept())?.place.may ?? [];
  const part = async <T>(rights: Right[], read: () => Promise<T>, otherwise: T): Promise<T> => {
    if (!rights.every((right) => may.includes(right))) return otherwise;
    return read().catch(() => otherwise);
  };
  const [owner, opportunities, note, booking] = await Promise.all([
    part(['users.list'], async () => (contact.ownerId === null ? null : ((await people({ at })).find((user) => user.id === contact.ownerId)?.name ?? null)), null),
    part(['opportunities.list', 'pipelines.list'], () => openOpportunities(at, contact.id), []),
    part(['records.timeline.list'], async () => {
      const { entries } = (await read('records.timeline.list', { recordId: contact.id, types: ['note'], limit: 1 }, inside(at))) as { entries: { summary: string }[] };
      return entries[0]?.summary.trim() || null;
    }, null),
    part(['calendars.bookings.list'], async () => {
      const { bookings } = (await read('calendars.bookings.list', { contactId: contact.id, limit: 1 }, inside(at))) as { bookings: { title?: string | null; start: string }[] };
      return bookings[0] ? { title: bookings[0].title ?? '', start: bookings[0].start } : null;
    }, null),
  ]);
  return { owner, opportunities, note, booking };
}

async function openOpportunities(at: string, contactId: string): Promise<Glance['opportunities']> {
  const filter = { all: [{ field: 'contactId', op: 'is', value: contactId }, { field: 'status', op: 'is', value: 'open' }] };
  const { opportunities } = (await read('opportunities.list', { filter, limit: 3, stageTotals: false }, inside(at))) as { opportunities: { name: string; stageId: string }[] };
  if (opportunities.length === 0) return [];
  const stages = new Map((await pipelinesOf(at)).flatMap((pipeline) => pipeline.stages.map((stage) => [stage.id, stage.name])));
  return opportunities.map(({ name, stageId }) => ({ name, stage: stages.get(stageId) ?? '' }));
}

async function pipelinesOf(at: string): Promise<Shape['pipelines']> {
  return ((await read('pipelines.list', {}, inside(at))) as { pipelines: Shape['pipelines'] }).pipelines;
}

async function shape({ at }: Requests['shape']['ask']): Promise<Shape> {
  const may = (await kept())?.place.may ?? [];
  const fields = may.includes('custom-fields.list') ? ((await read('custom-fields.list', { kind: 'contact' }, inside(at))) as { fields: { key: string; name: string; type: string }[] }).fields : [];
  const called = (name: RegExp, types: string[]): Shape['website'] => {
    const field = fields.find((one) => types.includes(one.type) && name.test(one.name.trim()));
    return field ? { key: field.key, name: field.name } : null;
  };
  return {
    jobTitle: called(/^(job ?title|title|job|role|position)$/i, ['text']),
    links: fields.filter(({ type }) => type === 'text' || type === 'link').map(({ key, name }) => ({ key, name })),
    website: called(/^(web ?site|web ?site url|web ?page|url|web)$/i, ['text', 'link']),
    pipelines: may.includes('opportunities.create') && may.includes('pipelines.list') ? await pipelinesOf(at) : [],
  };
}

async function tags({ at }: Requests['tags']['ask']): Promise<string[]> {
  const { tags: all } = (await read('tags.list', {}, inside(at))) as { tags: { name: string; usage: Record<string, number> }[] };
  const used = (tag: { usage: Record<string, number> }): number => tag.usage['contact'] ?? 0;
  return all.sort((a, b) => used(b) - used(a)).map((tag) => tag.name);
}

function inOrder(value: unknown): unknown {
  if (Array.isArray(value)) return value.map(inOrder);
  if (value === null || typeof value !== 'object') return value;
  return Object.fromEntries(Object.entries(value).sort(([a], [b]) => (a < b ? -1 : 1)).map(([key, inside]) => [key, inOrder(inside)]));
}

async function operationId(draft: Draft, part: string, input: object): Promise<string> {
  const bytes = await crypto.subtle.digest('SHA-256', new TextEncoder().encode([draft.id, draft.at, part, JSON.stringify(input)].join('\n')));
  return `ext.${[...new Uint8Array(bytes)].map((b) => b.toString(16).padStart(2, '0')).join('').slice(0, 48)}`;
}

async function change(draft: Draft, part: string, tool: Right, given: Record<string, unknown>): Promise<Reply> {
  const input = inOrder(given) as Record<string, unknown>;
  return call(tool, input, { ...inside(draft.at), operationId: await operationId(draft, part, input), approvalId: draft.approvals[part] });
}

const filled = (fields: Record<string, string>): Record<string, string> => Object.fromEntries(Object.entries(fields).filter(([, value]) => value.trim() !== ''));

export function dueAt(day: string): string {
  const [year = 0, month = 1, date = 1] = day.split('-').map(Number);
  return new Date(year, month - 1, date, 9).toISOString();
}

const SENT = 'sent';

interface Sent {
  save: string;
  input: Record<string, unknown>;
}

const isStale = (error: unknown): boolean => error instanceof CallError && error.fields.includes('version');

async function fillGaps(draft: Draft, id: string): Promise<{ reply: Reply | null; now: ContactOut; skipped: Skipped[] }> {
  const { at, more, adds } = draft;
  const save = JSON.stringify(inOrder([draft.id, at, id, adds, more, draft.fields]));
  const sent = (await chrome.storage.session.get(SENT))[SENT] as Sent | undefined;
  if (sent?.save === save) {
    try {
      const reply = await change(draft, 'contact', 'contacts.update', sent.input);
      return { reply, now: reply.data as ContactOut, skipped: [] };
    } catch (error) {
      if (!isStale(error)) throw error;
    }
  }
  for (let tries = 1; ; tries++) {
    const now = (await read('contacts.get', { id }, inside(at))) as ContactOut;
    const skipped: Skipped[] = [];
    const gap = (part: string, held: unknown, wanted: string | undefined): string | undefined => {
      const value = wanted?.trim();
      if (!value || held === value) return undefined;
      if (held === null || held === undefined || held === '') return value;
      skipped.push({ part, why: 'filled' });
      return undefined;
    };
    const gaps: Record<string, unknown> = {
      ...filled({ companyName: gap('company', now.companyName, more?.company) ?? '', city: gap('city', now.city, more?.city) ?? '' }),
    };
    const names = filled({ firstName: adds.firstName ?? '', lastName: adds.lastName ?? '' });
    if (Object.keys(names).length > 0) {
      if (!now.firstName && !now.lastName) Object.assign(gaps, names);
      else if (now.firstName !== names['firstName']) skipped.push({ part: 'name', why: 'filled' });
    }
    const fields = Object.fromEntries(Object.entries(draft.fields).map(([key, value]) => [key, gap(key.replaceAll('-', ' '), now.fields?.[key], value) ?? '']));
    if (Object.keys(filled(fields)).length > 0) gaps['fields'] = filled(fields);
    const [email, phone] = [adds.email?.trim() ?? '', adds.phone?.trim() ?? ''];
    const known = foundOf(now, at);
    for (const [part, list, value, who] of [['email', 'emails', holdsEmail(known, email) ? '' : email, { email, phone: '' }], ['phone', 'phones', holdsPhone(known, phone) ? '' : phone, { email: '', phone }]] as const) {
      if (!value) continue;
      if ((await search(at, sought(who), 5)).some((other) => other.id !== id && holds(other, who))) {
        skipped.push({ part, why: 'held' });
        continue;
      }
      const held = (now[list] ?? []).map(({ value: one, label, primary }) => ({ value: one, label: label ?? null, primary: primary ?? false }));
      gaps[list] = [...held, { value, primary: held.length === 0 }];
    }
    if (Object.keys(gaps).length === 0) return { reply: null, now, skipped };
    const input = { id, version: now.version, ...gaps };
    await chrome.storage.session.set({ [SENT]: { save, input } satisfies Sent });
    try {
      const reply = await change(draft, 'contact', 'contacts.update', input);
      return { reply, now: reply.data as ContactOut, skipped };
    } catch (error) {
      if (!isStale(error) || tries === 3) throw error;
    }
  }
}

async function linkProfile(draft: Draft, contact: Found): Promise<Reply | null> {
  if (!draft.profile) return null;
  const { at } = draft;
  for (const who of [...contact.emails.map((email) => ({ email, phone: '' })), ...contact.phones.map((phone) => ({ email: '', phone }))]) {
    const holders = await search(at, sought(who), 5);
    if (holders.length !== 1 || holders[0]?.id !== contact.id) continue;
    const reply = await change(draft, 'profile', 'contacts.upsert', { ...filled(who), handle: draft.profile.handle, blanksOnly: true });
    if ((reply.data as { contact: ContactOut }).contact.id === contact.id) return reply;
    if (reply.entryId) await call('activity-log.undo', { entryId: reply.entryId }, { ...inside(at), operationId: `ext.undo.${reply.entryId}` });
    return null;
  }
  return null;
}

async function saveOnce(draft: Draft): Promise<Saved> {
  const held = await kept();
  if (!held) throw new CallError('disconnected', 'madOps is not connected.');
  let contact = draft.existing;
  let outcome: Saved['outcome'] = 'untouched';
  let skipped: Skipped[] = [];
  const entries: string[] = [];
  const done = ({ data, entryId }: Reply): unknown => {
    if (entryId) entries.push(entryId);
    return data;
  };
  if (contact) {
    const { id } = contact;
    if (Object.keys(draft.adds).some((part) => part !== 'profile') || draft.more || Object.keys(draft.fields).length > 0) {
      const { reply, now, skipped: left } = await fillGaps(draft, id);
      if (reply) {
        done(reply);
        outcome = 'updated';
      }
      contact = foundOf(now, draft.at);
      skipped = left;
    }
    if (draft.adds.profile) {
      const linked = await linkProfile(draft, contact).catch((error: unknown) => {
        if (['refused', 'not-allowed'].includes(problemOf(error).trouble)) return null;
        throw error;
      });
      if (linked) {
        done(linked);
        outcome = 'updated';
      } else skipped.push({ part: 'profile', why: 'unclear' });
    }
  } else {
    const details = filled({
      firstName: draft.firstName.trim(),
      lastName: draft.lastName.trim(),
      email: draft.email.trim(),
      phone: draft.phone.trim(),
      companyName: draft.more?.company.trim() ?? '',
      city: draft.more?.city.trim() ?? '',
    });
    const fields = filled(draft.fields);
    const input = { ...details, ...(draft.profile ? { handle: draft.profile.handle } : {}), ...(Object.keys(fields).length > 0 ? { fields } : {}), ...(draft.tags?.length ? { tags: draft.tags } : {}) };
    const made = done(await change(draft, 'contact', 'contacts.upsert', { ...input, blanksOnly: true })) as { result: 'created' | 'updated'; contact: ContactOut; skipped: { field: string }[] };
    contact = foundOf(made.contact, draft.at);
    outcome = made.result;
    skipped = made.skipped.map(({ field }) => ({ part: field, why: 'held' }));
  }
  const recordIds = [contact.id];
  const extra = async (part: string, tool: Right, input: Record<string, unknown> | null): Promise<'saved' | Problem | null> => {
    if (!input) return null;
    try {
      done(await change(draft, part, tool, input));
      return 'saved';
    } catch (error) {
      return problemOf(error);
    }
  };
  const { task, opportunity } = draft;
  const note = [draft.note?.trim() ?? '', draft.lines.join('\n')].filter(Boolean).join('\n\n');
  const assignee = held.place.subAccountId === draft.at ? held.place.assignee : null;
  const saved = {
    contact,
    outcome,
    skipped,
    tags: await extra('tags', 'records.tags.add', draft.existing && draft.tags?.length ? { recordId: contact.id, tags: draft.tags } : null),
    opportunity: await extra('opportunity', 'opportunities.create', opportunity ? { ...opportunity, name: opportunity.name.trim() || contact.name, contactId: contact.id } : null),
    note: await extra('note', 'records.notes.create', note ? { recordIds, body: note } : null),
    task: await extra('task', 'tasks.create', task ? { title: task.title.trim() || `Follow up with ${contact.name}`, recordIds, dueAt: dueAt(task.day), ...(assignee ? { assigneeIds: [assignee.id] } : {}) } : null),
  };
  return { ...saved, entries };
}

async function undo({ at, contactId, entries }: Requests['undo']['ask']): Promise<'all' | 'some'> {
  let all = true;
  for (const entryId of entries.toReversed()) {
    const { data } = await call('activity-log.undo', { entryId }, { ...inside(at), operationId: `ext.undo.${entryId}` });
    const { conflicts } = data as { conflicts: { recordId: string }[] };
    if (conflicts.some(({ recordId }) => recordId === contactId)) all = false;
  }
  return all ? 'all' : 'some';
}

const saves = new Map<string, Promise<Saved>>();

function save({ draft }: Requests['save']['ask']): Promise<Saved> {
  const going = saves.get(draft.id);
  if (going) return going;
  const started = saveOnce(draft).finally(() => saves.delete(draft.id));
  saves.set(draft.id, started);
  return started;
}

async function people({ at }: Requests['people']['ask']): Promise<Client[]> {
  const { users } = (await read('users.list', { limit: 200 }, inside(at))) as { users: Client[] };
  return users.map(({ id, name }) => ({ id, name }));
}

async function clients(): Promise<Client[]> {
  const held = await kept();
  if (held?.place.reach !== 'all') return held?.place.clients ?? [];
  const all = await listed(held.connection);
  const now = await kept();
  if (now?.connection.key === held.connection.key) await keep({ ...now, place: { ...now.place, clients: all } });
  return all;
}

async function move({ client }: Requests['move']['ask']): Promise<Place> {
  const held = await kept();
  if (!held) throw new CallError('disconnected', 'madOps is not connected.');
  const others = held.place.clients;
  const known = others.some(({ id }) => id === client.id) ? others.map((other) => (other.id === client.id ? client : other)) : [...others, client];
  return enter({ ...held.connection, subAccountId: client.id }, { clients: known, reach: held.place.reach });
}

async function assign({ assignee }: Requests['assign']['ask']): Promise<null> {
  const held = await kept();
  if (held) await keep({ ...held, place: { ...held.place, assignee } });
  return null;
}

const answers: { [K in keyof Requests]: (asked: Requests[K]['ask']) => Promise<Requests[K]['answer']> } = {
  place: async () => (await kept())?.place ?? null,
  refresh,
  connect,
  move,
  clients,
  people,
  assign,
  find,
  findEach,
  glance,
  tags,
  shape,
  save,
  undo,
  disconnect,
};

chrome.runtime.onMessage.addListener((message, sender, respond) => {
  if (sender.id !== chrome.runtime.id || !sender.url?.startsWith(chrome.runtime.getURL(''))) return false;
  const { kind, ...asked } = message as { kind: keyof Requests };
  if (!Object.hasOwn(answers, kind)) return false;
  (answers[kind] as (asked: object) => Promise<unknown>)(asked).then(
    (value) => respond({ ok: true, value }),
    (error: unknown) => respond({ ok: false, problem: problemOf(error) }),
  );
  return true;
});

chrome.contextMenus.onClicked.addListener((info, tab) => {
  const link = info.linkUrl && /^(mailto|tel):/i.test(info.linkUrl) ? info.linkUrl : null;
  const picked: Picked = { tab: { ...(tab?.id === undefined ? {} : { id: tab.id }), ...(tab?.url ? { url: tab.url } : {}) }, link, at: Date.now() };
  void chrome.storage.session.set({ [PICKED]: picked });
  const inWindow = (): Promise<unknown> => chrome.windows.create({ url: 'popup.html?window', type: 'popup', width: 384, height: 640 });
  const opened = chrome.action.openPopup?.() ?? inWindow();
  opened.catch(inWindow);
});

chrome.runtime.onInstalled.addListener(({ reason }) => {
  void chrome.contextMenus.removeAll().then(() => {
    const title = 'Save to madOps';
    chrome.contextMenus.create({ id: 'selection', title, contexts: ['selection'] });
    chrome.contextMenus.create({ id: 'link', title, contexts: ['link'], targetUrlPatterns: ['mailto:*', 'tel:*'] });
  });
  if (reason === 'install') void chrome.runtime.openOptionsPage();
});
