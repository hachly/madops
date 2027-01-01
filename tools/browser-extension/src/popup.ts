// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: MIT

import type { Problem } from './api.ts';
import { peopleIn, peopleOn, personIn, phoneOf, splitName, webAddress, type Person } from './extract.ts';
import { listBusy, rowsOf, saveTicked, showList, type Row } from './list.ts';
import { ask, nameIn, PICKED, type Draft, type Found, type Gap, type Glance, type Picked, type Place, type Requests, type Saved, type Shape } from './messages.ts';
import { byId, icon, initials, make, toneOf, wear } from './page.ts';
import { readPage } from './read-page.ts';
import { readPeople, readSelection, type Selected, type SomeoneSeen } from './read-selection.ts';
import { holdsEmail, holdsHandle, holdsPhone } from './same.ts';
import { looksFor, onPage, type OnPage } from './sites/index.ts';

const EMAIL = /^[^@\s]+@[^@\s.]+(\.[^@\s.]+)+$/;
const TYPED = ['firstName', 'lastName', 'email', 'phone'] as const;
const KEPT = 'draft';

const field = (name: (typeof TYPED)[number]): HTMLInputElement => byId<HTMLInputElement>(name);
const note = byId<HTMLTextAreaElement>('note');
const taskTitle = byId<HTMLInputElement>('taskTitle');
const tagName = byId<HTMLInputElement>('tagName');
const day = byId<HTMLInputElement>('day');
const client = byId<HTMLSelectElement>('client');
const save = byId<HTMLButtonElement>('save');

let place: Place;
let page: chrome.Tab = {};
let draft: Draft;
let matches: Found[] = [];
let alike: Found[] = [];
const glances = new Map<string, Glance>();
let library: string[] = [];
let shape: Shape | null = null;
let box: 'note' | 'task' | 'tag' | 'more' | null = null;
let brief = false;
let checked = '';
let checking: Promise<boolean> = Promise.resolve(true);
let editing = false;
let everyone: Row[] = [];
let opened: Row | null = null;
let pageClosed = false;

const draftName = (): string => `${draft.firstName} ${draft.lastName}`.trim();
const can = (right: Place['may'][number]): boolean => place.may.includes(right);

const clientName = (): string => nameIn(place, draft.at);

const remember = (): Promise<void> => (opened ? Promise.resolve() : chrome.storage.session.set({ [KEPT]: draft }));
const forget = (): Promise<void> => chrome.storage.session.remove(KEPT);

function dayIn(days: number): string {
  const date = new Date();
  date.setDate(date.getDate() + days);
  return [date.getFullYear(), date.getMonth() + 1, date.getDate()].map((n) => String(n).padStart(2, '0')).join('-');
}

const wordsOf = ({ text, links }: Selected): string => [text, ...links].join('\n');

function newDraft(selected: Selected | null, one: Person = personIn(selected ?? { text: '', links: [] }), from: OnPage | null = null): Draft {
  const { emails, phones, company, jobTitle, website, city, ...person } = one;
  return {
    id: crypto.randomUUID(),
    at: place.subAccountId,
    page: page.url ?? '',
    selected: selected ? wordsOf(selected) : '',
    ...person,
    email: emails[0] ?? '',
    phone: phones[0] ?? '',
    otherEmails: emails.slice(1),
    otherPhones: phones.slice(1),
    read: from !== null,
    unsure: from?.unsure ?? false,
    profile: from?.profile ?? null,
    note: null,
    task: null,
    existing: null,
    adds: {},
    tags: null,
    guess: { company, jobTitle, website, city },
    more: null,
    fields: {},
    lines: [],
    opportunity: null,
    saving: false,
    approvals: {},
  };
}

function chipsOf(box: HTMLElement, values: string[], pick: (value: string) => void): void {
  box.hidden = values.length === 0;
  box.replaceChildren(
    ...values.map((value) => {
      const chip = make('button', 'chip', value);
      chip.type = 'button';
      chip.title = 'Use this instead';
      chip.addEventListener('click', () => pick(value));
      return chip;
    }),
  );
}

function hint(name: 'email' | 'phone', words: string, wrong = false): void {
  const shown = byId(`${name}Hint`);
  shown.hidden = words === '';
  shown.textContent = words;
  shown.toggleAttribute('data-wrong', wrong);
  field(name).closest('.field')?.toggleAttribute('data-wrong', wrong);
  field(name).setAttribute('aria-invalid', String(wrong));
}

function showPhoneHint(): void {
  const country = place.country ? new Intl.DisplayNames('en', { type: 'region' }).of(place.country) : undefined;
  const bare = draft.phone.trim() !== '' && phoneOf(draft.phone)?.startsWith('+') === false;
  hint('phone', bare && country ? `No country code, so ${place.brand} uses the one for ${country}.` : '');
}

function status(is: 'looking' | 'new' | 'known' | 'quiet', words: string): void {
  const shown = byId('status');
  shown.dataset['is'] = is;
  shown.replaceChildren(is === 'known' ? icon('person') : is === 'new' ? icon('spark') : make('i', 'dot'), make('span', '', words));
  if (is === 'quiet') shown.replaceChildren(words ? make('span', '', words) : '');
}

interface Way {
  icon: string;
  calm?: boolean;
  title: string;
  detail: string;
  action?: [string, () => void];
}

function wayOut(problem: Problem): Way {
  const settings = (): void => void openSettings();
  switch (problem.trouble) {
    case 'offline':
      return { icon: 'offline', calm: true, title: "You're offline", detail: 'What you typed is kept. Try again once you have a connection.', action: ['Try again', () => again()] };
    case 'unreachable':
      return { icon: 'offline', calm: true, title: "Can't reach madOps", detail: 'What you typed is kept, and trying again never saves anybody twice.', action: ['Try again', () => again()] };
    case 'wrong-key':
      return { icon: 'key', title: 'Your key no longer works', detail: 'It was removed or has ended. Make a new one in madOps and connect again.', action: ['Connect again', settings] };
    case 'no-access':
      return { icon: 'lock', title: 'Your browser is blocking madOps', detail: 'Let the extension reach madOps again.', action: ['Fix it', settings] };
    case 'disconnected':
      return { icon: 'key', title: 'madOps is disconnected', detail: 'Connect it to save people.', action: ['Connect', settings] };
    case 'not-allowed':
      return { icon: 'lock', title: "Your key isn't allowed to do this", detail: problem.message };
    case 'approval':
      return { icon: 'lock', calm: true, title: 'Somebody has to approve this first', detail: `Approve it in ${place.brand}, then try again here.`, action: ['Try again', () => again()] };
    default:
      return { icon: 'alert', title: "That wasn't saved", detail: problem.message, action: ['Try again', () => again()] };
  }
}

function trouble(problem: Problem | null): void {
  const box = byId('trouble');
  box.hidden = problem === null;
  if (!problem) return;
  const way = wayOut(problem);
  box.dataset['is'] = way.calm ? 'calm' : 'bad';
  const inside = make('div', '', make('strong', '', way.title), way.detail);
  if (way.action) {
    const button = make('button', '', way.action[0]);
    button.type = 'button';
    button.addEventListener('click', way.action[1]);
    inside.append(make('br', ''), button);
  }
  box.replaceChildren(icon(way.icon), inside);
}

let again: () => void = () => undefined;

function drawHero(name: string): void {
  const hero = byId('hero');
  hero.dataset['tone'] = toneOf(name);
  byId('avatar').replaceChildren(initials(name) || icon('person'));
}

const mayFill = (known: Found | null): boolean => (known ? can('contacts.update') && can('contacts.get') : can('contacts.upsert'));

function addable(contact: Found): Draft['adds'] {
  if (!mayFill(contact)) return {};
  const email = draft.email.trim();
  const others = matches.filter(({ id }) => id !== contact.id);
  const adds: Draft['adds'] = {
    ...(draft.firstName.trim() && !contact.firstName && !contact.lastName ? { firstName: draft.firstName.trim(), ...(draft.lastName.trim() ? { lastName: draft.lastName.trim() } : {}) } : {}),
    ...(EMAIL.test(email) && ![contact, ...others].some((one) => holdsEmail(one, email)) ? { email } : {}),
    ...(phoneOf(draft.phone) && ![contact, ...others].some((one) => holdsPhone(one, draft.phone)) ? { phone: draft.phone.trim() } : {}),
  };
  const own = adds.email ?? adds.phone ?? contact.emails.find((one) => !others.some((other) => holdsEmail(other, one))) ?? contact.phones.find((one) => !others.some((other) => holdsPhone(other, one)));
  const { profile } = draft;
  if (own && can('contacts.upsert') && profile && ![contact, ...others].some((one) => holdsHandle(one, profile.handle))) adds.profile = profile.link.replace(/^https:\/\/(www\.)?/, '');
  return adds;
}

const GAPS: [Gap[], string, string][] = [
  [['firstName', 'lastName'], 'person', 'Add this name'],
  [['email'], 'mail', 'Add this email too'],
  [['phone'], 'phone', 'Add this phone too'],
  [['profile'], 'link', 'Link this profile, to recognise it next time'],
];

function when(start: string): string {
  return new Intl.DateTimeFormat(undefined, { weekday: 'short', day: 'numeric', month: 'short', hour: 'numeric', minute: '2-digit' }).format(new Date(start));
}

function glanceRows(contact: Found): HTMLElement[] {
  const seen = glances.get(contact.id);
  const row = (symbol: string, label: string, words: string, aside = ''): HTMLElement => {
    const text = make('span', '', words);
    if (aside) text.append(' ', make('small', '', aside));
    const made = make('div', 'fact glance', icon(symbol), make('span', 'unseen', `${label}: `), text);
    made.title = `${label}: ${words}`;
    return made;
  };
  const rows: HTMLElement[] = [];
  if (seen?.owner) rows.push(row('person', 'Owner', seen.owner, 'Owner'));
  for (const { name, stage } of seen?.opportunities ?? []) rows.push(row('chart', 'Opportunity', name, stage));
  if (seen?.booking) rows.push(row('day', 'Next appointment', when(seen.booking.start), seen.booking.title));
  if (seen?.note) rows.push(row('note', 'Latest note', seen.note));
  if (contact.tags.length > 0) rows.push(make('div', 'chips worn', ...contact.tags.slice(0, 8).map((tag) => make('span', 'tag', tag)), ...(contact.tags.length > 8 ? [make('span', 'tag', `+${contact.tags.length - 8}`)] : [])));
  return rows;
}

function drawKnown(contact: Found): void {
  const facts = byId('known');
  const rows: HTMLElement[] = [];
  const [email, phone] = [contact.emails[0], contact.phones[0]];
  if (email) rows.push(make('div', 'fact', icon('mail'), make('span', '', email)));
  if (phone) rows.push(make('div', 'fact', icon('phone'), make('span', '', phone)));
  rows.push(...glanceRows(contact));
  const more = addable(contact);
  for (const [parts, symbol, words] of GAPS) {
    const values = parts.flatMap((part) => more[part] ?? []);
    if (values.length === 0) continue;
    const tick = make('input', '');
    tick.type = 'checkbox';
    tick.checked = parts.some((part) => draft.adds[part] !== undefined);
    tick.addEventListener('change', () => {
      for (const part of parts) {
        const value = more[part];
        if (tick.checked && value) draft.adds[part] = value;
        else delete draft.adds[part];
      }
      drawButton();
      void remember();
    });
    rows.push(make('label', 'fact add', icon(symbol), make('span', '', values.join(' '), make('br', ''), make('small', '', words)), tick));
  }
  const open = make('button', 'plain', `Open in ${place.brand}`, icon('open'));
  open.type = 'button';
  open.addEventListener('click', () => void openContact(contact));
  const edit = make('button', 'plain', draft.read ? 'Edit the details' : 'Edit what I selected');
  edit.type = 'button';
  edit.addEventListener('click', () => {
    editing = true;
    draw();
    field('email').focus();
  });
  rows.push(make('div', 'known-links', edit, open));
  facts.replaceChildren(...rows);
}

function drawChoices(): void {
  const box = byId('choices');
  box.hidden = editing || matches.length + alike.length < (alike.length > 0 ? 1 : 2);
  const choice = (contact: Found | null, name: string, detail: string): HTMLElement => {
    const pick = make('input', '');
    pick.type = 'radio';
    pick.name = 'contact';
    pick.checked = (contact?.id ?? null) === (draft.existing?.id ?? null);
    pick.addEventListener('change', () => {
      draft.existing = contact;
      if (contact) void readGlance(contact);
      draft.adds = contact ? addable(contact) : {};
      showRead();
      draw();
      void remember();
      byId('choices').querySelector<HTMLInputElement>(':checked')?.focus();
    });
    return make('label', 'choice', make('span', '', name, make('small', '', detail)), pick);
  };
  box.replaceChildren(
    ...(alike.length > 0 ? [choice(null, 'Somebody else', 'Save as a new Contact')] : []),
    ...[...matches, ...alike].map((contact) => choice(contact, contact.name, [contact.emails[0], contact.phones[0], contact.company].filter(Boolean).slice(0, 2).join(' · '))),
  );
}

function hasMore(): boolean {
  const { more } = draft;
  if (!more) return false;
  return Boolean((more.company.trim() && !draft.existing?.company) || (more.city.trim() && !draft.existing?.city) || (more.jobTitle.trim() && spotOf('jobTitle')) || (more.website.trim() && spotOf('website')) || (draft.profile && spotOf('link')));
}

function hasExtras(): boolean {
  return Boolean(draft.note?.trim()) || hasMore() || draft.opportunity !== null || Boolean(draft.tags?.length) || draft.task !== null || Object.keys(draft.adds).length > 0;
}

function drawButton(): void {
  const known = draft.existing;
  const words = byId('saveWord');
  save.setAttribute('aria-busy', String(draft.saving));
  save.disabled = !known && !can('contacts.upsert');
  if (draft.saving) words.textContent = 'Saving…';
  else if (!known) words.textContent = 'Save Contact';
  else words.textContent = hasExtras() ? `Add to ${known.firstName || known.name}` : `Open in ${place.brand}`;
}

function drawTask(): void {
  const { task } = draft;
  if (!task) return;
  if (document.activeElement !== taskTitle) taskTitle.value = task.title;
  taskTitle.placeholder = `Follow up with ${draft.existing?.name ?? (draftName() || 'them')}`;
  day.value = task.day;
  day.min = dayIn(0);
  byId('days').replaceChildren(
    ...([['Tomorrow', 1], ['3 days', 3], ['1 week', 7]] as const).map(([words, days]) => {
      const chip = make('button', 'chip', words);
      chip.type = 'button';
      chip.setAttribute('aria-pressed', String(task.day === dayIn(days)));
      chip.addEventListener('click', () => {
        task.day = dayIn(days);
        drawTask();
        void remember();
      });
      return chip;
    }),
  );
  byId('taskFor').textContent = place.assignee ? `Due at 9:00, for ${place.assignee.name}` : 'Due at 9:00. Nobody is assigned: choose who in Settings.';
}

function drawBoxes(): void {
  const filled = { note: Boolean(draft.note?.trim()), task: draft.task !== null, tag: Boolean(draft.tags?.length), more: hasMore() || draft.opportunity !== null };
  for (const [name, button] of [['note', 'addNote'], ['task', 'addTask'], ['tag', 'addTags'], ['more', 'addMore']] as const) {
    byId(`${name}Box`).hidden = box !== name;
    byId(button).setAttribute('aria-expanded', String(box === name));
    byId(button).toggleAttribute('data-filled', filled[name]);
  }
}

function unfold(name: NonNullable<typeof box>, ready: () => HTMLElement): void {
  box = box === name ? null : name;
  if (name === 'task') draft.task = box ? (draft.task ?? { title: '', day: dayIn(1) }) : null;
  if (name === 'note') draft.note ??= '';
  if (name === 'tag') draft.tags ??= [];
  draw();
  void remember();
  brief = false;
  if (!box) return;
  drawMore();
  ready().focus();
  byId(`${name}Box`).scrollIntoView({ block: 'nearest' });
}

const MORE = ['company', 'jobTitle', 'website', 'city'] as const;
const moreInputs = { company: byId<HTMLInputElement>('company'), jobTitle: byId<HTMLInputElement>('jobTitle'), website: byId<HTMLInputElement>('website'), city: byId<HTMLInputElement>('city') };
const stage = byId<HTMLSelectElement>('stage');
const deal = byId<HTMLInputElement>('deal');

type Spot = { key: string; name: string } | 'note' | null;

function spotOf(part: 'jobTitle' | 'website' | 'link'): Spot {
  const free = (field: { key: string; name: string } | null | undefined): Spot => (field && !draft.existing?.filled.includes(field.key) ? field : null);
  const otherwise = draft.read && !draft.existing && can('records.notes.create') ? 'note' : null;
  if (part !== 'link') return free(shape?.[part]) ?? otherwise;
  const site = draft.profile?.site;
  if (!site) return null;
  const called = new RegExp(`^(${site}${site === 'X' ? '|twitter|x ?/ ?twitter' : ''})( (url|link|profile|page|address))*$`, 'i');
  const own = shape?.links.find(({ name }) => called.test(name.trim()));
  if (own) return free(own);
  return (draft.more?.website.trim() ? null : free(shape?.website)) ?? otherwise;
}

function drawMore(): void {
  const known = draft.existing;
  const asides = { company: '', city: '', jobTitle: '', website: '' };
  const may = { company: !known?.company, city: !known?.city, jobTitle: false, website: false };
  for (const part of ['jobTitle', 'website'] as const) {
    const spot = spotOf(part);
    may[part] = spot !== null;
    asides[part] = spot === 'note' && shape ? 'in a note' : '';
    if (spot && spot !== 'note') byId(`${part}Word`).textContent = spot.name;
  }
  for (const part of MORE) {
    byId(`${part}Row`).hidden = !mayFill(known) || !may[part] || (brief && !draft.guess[part]);
    byId(`${part}Aside`).textContent = asides[part];
    if (document.activeElement !== moreInputs[part]) moreInputs[part].value = draft.more?.[part] ?? '';
  }
  const link = spotOf('link');
  byId('linkRow').hidden = !draft.profile || (known !== null && link === null);
  byId('linkWord').textContent = draft.profile?.site ?? '';
  byId('link').textContent = draft.profile?.link.replace(/^https:\/\/(www\.)?/, '') ?? '';
  byId('linkAside').textContent = !shape || !link ? '' : link === 'note' ? 'in a note' : link.key === shape.website?.key ? `in ${link.name}` : '';
  byId('stageRow').hidden = brief || !shape?.pipelines.length;
  byId('dealRow').hidden = draft.opportunity === null;
  if (document.activeElement !== deal) deal.value = draft.opportunity?.name ?? '';
  deal.placeholder = known?.name ?? (draftName() || 'Their name');
  const none = make('option', '', 'None');
  none.value = '';
  stage.replaceChildren(
    none,
    ...(shape?.pipelines ?? []).map((pipeline) => {
      const group = make('optgroup', '');
      group.label = pipeline.name;
      for (const { id, name } of pipeline.stages) {
        const option = make('option', '', name);
        option.value = id;
        group.append(option);
      }
      return group;
    }),
  );
  stage.value = draft.opportunity?.stageId ?? '';
}

async function readShape(): Promise<void> {
  if (shape) return;
  const at = draft.at;
  const answer = await ask('shape', { at });
  if (answer.ok && at === draft.at) shape = answer.value;
}

async function openMore(): Promise<void> {
  draft.more ??= { ...draft.guess, ...(draft.existing?.company ? { company: '' } : {}), ...(draft.existing?.city ? { city: '' } : {}) };
  draw();
  await readShape();
  draw();
  drawButton();
  byId('moreBox').scrollIntoView({ block: 'nearest' });
  void remember();
}

function takeMore(): void {
  draft.more ??= { ...draft.guess };
  for (const part of MORE) draft.more[part] = moreInputs[part].value;
  drawMore();
  drawBoxes();
  drawButton();
  void remember();
}

function showRead(): void {
  if (!draft.read) return;
  if (draft.existing) {
    if (JSON.stringify(draft.more) !== JSON.stringify(draft.guess)) return;
    draft.more = null;
    if (box === 'more') box = null;
  } else if (!draft.more) {
    draft.more = { ...draft.guess };
    brief = true;
    if (draft.profile || MORE.some((part) => draft.guess[part])) box ??= 'more';
  }
  if (!shape && draft.more) void readShape().then(draw);
}

function settleSpots(): void {
  Object.assign(draft, { fields: {}, lines: [] });
  if (!draft.more) return;
  if (draft.existing?.company) draft.more.company = '';
  if (draft.existing?.city) draft.more.city = '';
  const website = webAddress(draft.more.website);
  draft.more.website = website;
  for (const [part, label, value] of [['jobTitle', 'Job title', draft.more.jobTitle.trim()], ['website', 'Website', website], ['link', draft.profile?.site ?? '', draft.profile?.link ?? '']] as const) {
    const spot = spotOf(part);
    if (!value || !spot) continue;
    if (spot === 'note') draft.lines.push(`${label}: ${value}`);
    else draft.fields[spot.key] = value;
  }
}

function turnKind(): void {
  const name = draftName();
  draft.business = !draft.business;
  Object.assign(draft, draft.business ? { firstName: name, lastName: '' } : splitName(name));
  for (const more of [draft.guess, draft.more]) {
    if (more && draft.business) more.company ||= name;
    else if (more?.company === name) more.company = '';
  }
  changed();
}

function drawTags(): void {
  const chosen = draft.tags;
  if (!chosen) return;
  const worn = new Set(draft.existing?.tags.map((tag) => tag.toLowerCase()));
  const offered = library.filter((tag) => !worn.has(tag.toLowerCase()));
  byId('tagList').replaceChildren(
    ...[...new Set([...chosen, ...offered.slice(0, 6)])].map((tag) => {
      const chip = make('button', 'chip', tag);
      chip.type = 'button';
      chip.setAttribute('aria-pressed', String(chosen.includes(tag)));
      chip.addEventListener('click', () => pickTag(tag));
      return chip;
    }),
  );
  byId('tagNames').replaceChildren(
    ...offered.map((tag) => {
      const option = make('option', '');
      option.value = tag;
      return option;
    }),
  );
}

function pickTag(tag: string): void {
  const chosen = draft.tags ?? [];
  draft.tags = chosen.includes(tag) ? chosen.filter((other) => other !== tag) : [...chosen, tag];
  drawTags();
  drawBoxes();
  drawButton();
  void remember();
}

function takeTag(): void {
  const typed = tagName.value.trim().replace(/,+$/, '').slice(0, 100);
  tagName.value = '';
  if (!typed) return;
  const known = [...(draft.tags ?? []), ...library].find((tag) => tag.toLowerCase() === typed.toLowerCase()) ?? typed;
  if (!draft.tags?.includes(known)) pickTag(known);
}

async function readLibrary(): Promise<void> {
  if (library.length > 0 || !can('tags.list')) return;
  const answer = await ask('tags', { at: draft.at });
  if (answer.ok) library = answer.value;
  drawTags();
}

function draw(): void {
  const known = editing ? null : draft.existing;
  for (const name of TYPED) if (document.activeElement !== field(name)) field(name).value = draft[name];
  field('firstName').hidden = byId('fields').hidden = known !== null;
  field('lastName').hidden = known !== null || draft.business;
  field('firstName').placeholder = draft.business ? 'Business name' : 'First name';
  byId('kind').hidden = known !== null || !draft.unsure;
  byId('kind').textContent = draft.business ? 'A person?' : 'A business?';
  byId('known').hidden = byId('knownName').hidden = known === null;
  byId('knownName').textContent = known?.name ?? '';
  byId('knownCompany').hidden = !known?.company;
  byId('knownCompany').textContent = known?.company ?? '';
  drawHero(known?.name ?? draftName());
  if (known) drawKnown(known);
  drawChoices();
  const maybe = byId('maybe');
  maybe.hidden = known !== null || !draft.maybe || draftName() !== '';
  maybe.textContent = `Is this ${draft.maybe ?? ''}?`;
  chipsOf(byId('otherEmails'), draft.otherEmails, (value) => swap('email', 'otherEmails', value));
  chipsOf(byId('otherPhones'), draft.otherPhones, (value) => swap('phone', 'otherPhones', value));
  hint('email', '');
  showPhoneHint();
  byId('addNote').hidden = !can('records.notes.create');
  byId('addTask').hidden = !can('tasks.create');
  byId('addTags').hidden = !can(draft.existing ? 'records.tags.add' : 'contacts.upsert');
  byId('addMore').hidden = !mayFill(draft.existing) && !(can('opportunities.create') && can('pipelines.list'));
  drawTags();
  drawMore();
  drawBoxes();
  if (document.activeElement !== note) note.value = draft.note ?? '';
  byId('addPage').hidden = !/^https?:/.test(page.url ?? '') || (draft.note ?? '').includes(page.url ?? '');
  byId('findPeople').hidden = pageClosed || opened !== null || everyone.length > 0 || known !== null || draft.read || Boolean(draft.email.trim() || draft.phone.trim());
  drawTask();
  drawButton();
}

function swap(part: 'email' | 'phone', others: 'otherEmails' | 'otherPhones', value: string): void {
  draft[others] = draft[others].map((other) => (other === value ? draft[part] : other)).filter(Boolean);
  draft[part] = value;
  changed();
  field(part).focus();
}

function changed(): void {
  void remember();
  draw();
  void check();
}

function check(): Promise<boolean> {
  const email = EMAIL.test(draft.email.trim()) ? draft.email.trim() : '';
  const phone = phoneOf(draft.phone) ?? '';
  const handle = draft.profile?.handle;
  const { firstName, lastName, business } = draft;
  const name = draft.read && firstName.trim() ? { firstName: firstName.trim(), lastName: lastName.trim(), business } : null;
  const asked = JSON.stringify([draft.at, email, phone, handle, name]);
  if (asked === checked) return checking;
  checked = asked;
  checking = look(asked, { email, phone, handle, name });
  return checking;
}

async function look(asked: string, who: Omit<Requests['find']['ask'], 'at'>): Promise<boolean> {
  if (!can('contacts.list')) {
    status('quiet', '');
    return true;
  }
  if (!who.email && !who.phone && !who.handle && !who.name) {
    settle({ found: [], alike: [] });
    return true;
  }
  status('looking', `Checking ${clientName()}…`);
  const answer = await ask('find', { at: draft.at, ...who });
  if (asked !== checked) return checking;
  if (!answer.ok) {
    checked = '';
    status('quiet', '');
    trouble(answer.problem);
    again = () => {
      trouble(null);
      void check();
    };
    return false;
  }
  trouble(null);
  const [first, second] = answer.value.found;
  if (first && !second) {
    const more = readGlance(first);
    await Promise.race([more, new Promise((resolve) => setTimeout(resolve, 600))]);
    if (asked !== checked) return checking;
  }
  settle(answer.value);
  return true;
}

async function readGlance(contact: Found): Promise<void> {
  if (glances.has(contact.id)) return;
  const answer = await ask('glance', { at: draft.at, contact });
  if (!answer.ok) return;
  glances.set(contact.id, answer.value);
  if (draft.existing?.id === contact.id && !draft.saving && byId('saved').hidden) draw();
}

function settle({ found, alike: named }: Requests['find']['answer']): void {
  [matches, alike] = [found, named];
  const kept = [...found, ...named].find((contact) => contact.id === draft.existing?.id);
  if (!kept) editing = false;
  draft.existing = kept ?? found[0] ?? null;
  showRead();
  if (!kept) draft.adds = draft.existing && found.length === 1 ? addable(draft.existing) : {};
  if (found.length > 1) status('known', 'More than one Contact has these details. Which one?');
  else if (found.length === 1) status('known', `Already in ${clientName()}`);
  else if (named.length > 0) status('known', `Same name in ${clientName()}. Is this them?`);
  else if (draft.email || draft.phone || draft.profile) status('new', `New to ${clientName()}`);
  else status('quiet', emptyWords);
  draw();
  void remember();
}

let emptyWords = '';

function valid(): boolean {
  const [email, phone] = [draft.email.trim(), draft.phone.trim()];
  if (email && !EMAIL.test(email)) {
    hint('email', "That email isn't complete.", true);
    field('email').focus();
    return false;
  }
  if (phone && !phoneOf(phone)) {
    hint('phone', "That doesn't look like a phone number.", true);
    field('phone').focus();
    return false;
  }
  if (!email && !phone && !draft.profile) {
    hint('email', 'Add an email or a phone, so nobody is ever saved twice.', true);
    field('email').focus();
    return false;
  }
  return true;
}

async function submit(): Promise<void> {
  if (draft.saving) return;
  if (draft.tags) takeTag();
  if (!draft.existing) {
    if (!valid()) return;
    draft.saving = true;
    drawButton();
    const asked = alike.length > 0;
    const [sure] = await Promise.all([check(), draft.more ? readShape() : null]);
    draft.saving = false;
    drawButton();
    if (!sure || draft.existing || (!asked && alike.length > 0)) return;
  } else if (!hasExtras()) {
    await openContact(draft.existing);
    return;
  }
  settleSpots();
  await send();
}

function freeze(on: boolean): void {
  for (const part of ['fields', 'kind', 'extras', 'noteBox', 'taskBox', 'tagBox', 'moreBox', 'hero', 'known', 'choices']) byId(part).inert = on;
  client.disabled = on;
}

async function send(): Promise<void> {
  draft.saving = true;
  editing = false;
  trouble(null);
  drawButton();
  freeze(true);
  await remember();
  const answer = await ask('save', { draft });
  draft.saving = false;
  freeze(false);
  if (!answer.ok) {
    if (answer.problem.approvalId) draft.approvals['contact'] = answer.problem.approvalId;
    await (answer.problem.trouble === 'disconnected' ? forget() : remember());
    drawButton();
    trouble(answer.problem);
    again = () => void send();
    byId('trouble').querySelector('button')?.focus();
    return;
  }
  await showSaved(answer.value);
}

async function showSaved({ contact, outcome, skipped, note: noted, task, tags, opportunity, entries }: Saved): Promise<void> {
  const parts: HTMLElement[] = [];
  let failed = false;
  for (const [part, result, words] of [['tags', tags, 'Tags'], ['opportunity', opportunity, 'Opportunity'], ['note', noted, 'Note'], ['task', task, 'Follow-up Task']] as const) {
    if (result === null) continue;
    if (result === 'saved') {
      const item = make('li', '', icon('check'), make('span', '', `${words} added`));
      item.dataset['is'] = 'saved';
      parts.push(item);
      continue;
    }
    failed = true;
    if (result.approvalId) draft.approvals[part] = result.approvalId;
    const retry = make('button', '', 'Try again');
    retry.type = 'button';
    retry.addEventListener('click', () => {
      retry.disabled = true;
      void send();
    });
    const item = make('li', '', icon('alert'), make('span', '', `${words} not added. ${result.trouble === 'refused' ? result.message : `${wayOut(result).title}.`}`), retry);
    item.dataset['is'] = 'failed';
    parts.push(item);
  }
  const why = { held: 'another Contact has it', filled: 'this Contact got one in the meantime', unclear: 'linking it takes an email or phone that only this Contact has' };
  for (const left of skipped) parts.push(make('li', '', icon('alert'), make('span', '', `The ${left.part} was left out: ${why[left.why]}.`)));
  const cutOff = [tags, noted, task, opportunity].some((part) => part !== null && part !== 'saved' && part.trouble === 'disconnected');
  await (failed && !cutOff ? remember() : forget());

  byId('form').hidden = true;
  client.disabled = true;
  if (opened) Object.assign(opened, { known: contact, added: outcome === 'created', ticked: false });
  byId('savedBack').hidden = opened === null;
  const view = byId('saved');
  view.hidden = false;
  byId('savedHero').dataset['tone'] = toneOf(contact.name);
  byId('savedAvatar').replaceChildren(initials(contact.name) || icon('person'));
  byId('savedTitle').textContent = contact.name;
  const where = clientName();
  byId('savedDetail').textContent = {
    created: `Now a Contact in ${where}.`,
    updated: draft.existing ? `Updated in ${where}.` : `Was already in ${where}. We only filled in what was missing.`,
    untouched: `Already a Contact in ${where}.`,
  }[outcome];
  byId('savedParts').replaceChildren(...parts);
  const undo = byId<HTMLButtonElement>('undo');
  view.removeAttribute('data-undone');
  undo.hidden = entries.length === 0 || !can('activity-log.undo');
  undo.disabled = false;
  undo.textContent = 'Undo';
  undo.onclick = () => void takeBack(contact, outcome === 'created', entries);
  const open = byId('openSaved');
  open.hidden = false;
  open.replaceChildren(`Open in ${place.brand}`, icon('open'));
  open.onclick = () => void openContact(contact);
  open.focus();
}

async function takeBack(contact: Found, created: boolean, entries: string[]): Promise<void> {
  const undo = byId<HTMLButtonElement>('undo');
  undo.disabled = true;
  undo.textContent = 'Undoing…';
  const answer = await ask('undo', { at: draft.at, contactId: contact.id, entries });
  if (!answer.ok || answer.value === 'some') {
    undo.disabled = false;
    undo.textContent = 'Undo';
    const why = answer.ok ? 'Somebody changed this Contact since, so it stays as it is.' : answer.problem.trouble === 'refused' ? answer.problem.message : `${wayOut(answer.problem).title}.`;
    byId('savedParts').replaceChildren(make('li', '', icon('alert'), make('span', '', `Not all undone. ${why}`)));
    if (answer.ok) undo.hidden = true;
    return;
  }
  undo.hidden = true;
  byId('saved').toggleAttribute('data-undone', true);
  byId('savedDetail').textContent = created ? `Undone. Not in ${clientName()} any more.` : `Undone. As it was in ${clientName()}.`;
  byId('savedParts').replaceChildren();
  byId('openSaved').hidden = created;
  Object.assign(draft, { id: crypto.randomUUID(), existing: null, approvals: {} });
  if (opened) Object.assign(opened, { known: undefined, added: false });
  await forget();
  byId('savedTitle').focus();
}

async function openContact(contact: Found): Promise<void> {
  await forget();
  await chrome.tabs.create({ url: contact.url });
  window.close();
}

async function openSettings(): Promise<void> {
  await chrome.runtime.openOptionsPage();
  window.close();
}

async function findPeople(): Promise<void> {
  if (page.id === undefined) return;
  let seen: SomeoneSeen[] = [];
  try {
    const frames = await chrome.scripting.executeScript({ target: { tabId: page.id, allFrames: true }, func: readPeople });
    seen = frames.flatMap((frame) => (Array.isArray(frame.result) ? frame.result : []));
  } catch {
  }
  const people = peopleOn(seen);
  const [only] = people;
  if (people.length > 1) return list(people);
  if (!only) {
    status('quiet', "Nobody found: this page has no email links, phone links or contact cards. Highlight their details instead.");
    return;
  }
  draft = newDraft(null, only);
  changed();
  save.focus();
}

function list(people: Person[]): void {
  everyone = rowsOf(people.map((person) => newDraft(null, person)));
  void listEveryone();
}

async function listEveryone(): Promise<void> {
  opened = null;
  trouble(null);
  byId('form').hidden = byId('saved').hidden = true;
  client.disabled = false;
  await showList(everyone, {
    client: clientName,
    may: { look: can('contacts.list'), add: can('contacts.upsert') },
    open: (contact) => void openContact(contact),
    trouble: (problem, retry) => {
      trouble(problem);
      again = () => {
        trouble(null);
        retry();
      };
    },
    edit: (row) => {
      opened = row;
      draft = row.draft;
      [matches, alike, checked, editing, box] = [[], [], '', false, null];
      trouble(null);
      byId('form').hidden = false;
      byId('backToPeople').hidden = false;
      draw();
      field('firstName').focus();
      void check();
    },
  });
}

function back(): void {
  if (draft.saving) return;
  settleSpots();
  if (opened && !opened.added) opened.known = undefined;
  void listEveryone();
}

async function takePicked(): Promise<Picked | null> {
  const picked = (await chrome.storage.session.get(PICKED))[PICKED] as Picked | undefined;
  if (!picked) return null;
  await chrome.storage.session.remove(PICKED);
  return Date.now() - picked.at < 10_000 ? picked : null;
}

async function pageItself(): Promise<OnPage | null> {
  if (page.id === undefined) return null;
  try {
    const [frame] = await chrome.scripting.executeScript({ target: { tabId: page.id }, func: readPage, args: [looksFor(page.url ?? '')] });
    return frame?.result ? onPage(frame.result) : null;
  } catch {
    return null;
  }
}

const isBlank = ({ firstName, lastName, email, phone, note: noted, task, tags }: Draft): boolean => !firstName && !lastName && !email && !phone && !noted && !task && !tags?.length;

async function selection(): Promise<{ selected: Selected | null; closed: boolean }> {
  try {
    if (page.id === undefined) throw new Error('No page.');
    const frames = await chrome.scripting.executeScript({ target: { tabId: page.id, allFrames: true }, func: readSelection });
    const found = frames.map((frame) => frame.result).find((result) => typeof result?.text === 'string' && Array.isArray(result.links));
    return { selected: found ?? null, closed: false };
  } catch {
    return { selected: null, closed: true };
  }
}

function listen(): void {
  let pause: ReturnType<typeof setTimeout> | undefined;
  for (const name of TYPED) {
    field(name).addEventListener('input', () => {
      draft[name] = field(name).value;
      void remember();
      const named = name === 'firstName' || name === 'lastName';
      if (named) {
        drawHero(draftName());
        byId('maybe').hidden = !draft.maybe || draftName() !== '';
        if (!draft.read) return;
      }
      if (name === 'phone') showPhoneHint();
      else if (name === 'email') hint('email', '');
      clearTimeout(pause);
      pause = setTimeout(() => void check(), 350);
    });
    field(name).addEventListener('paste', (event) => {
      const text = event.clipboardData?.getData('text/plain') ?? '';
      const person = personIn({ text, links: [] });
      if (!text.trim().includes('\n') && [person.firstName, person.emails[0], person.phones[0]].filter(Boolean).length < 2) return;
      event.preventDefault();
      field(name).blur();
      const { selected, note: noted, task, tags } = draft;
      draft = { ...newDraft({ text, links: [] }), selected, note: noted, task, tags };
      if (box === 'more') box = null;
      changed();
      save.focus();
    });
  }
  byId('maybe').addEventListener('click', () => {
    Object.assign(draft, splitName(draft.maybe ?? ''));
    changed();
    save.focus();
  });
  byId('addNote').addEventListener('click', () => unfold('note', () => note));
  note.addEventListener('input', () => {
    draft.note = note.value;
    drawBoxes();
    drawButton();
    void remember();
  });
  note.addEventListener('keydown', (event) => {
    if (event.key === 'Enter' && (event.metaKey || event.ctrlKey)) byId<HTMLFormElement>('form').requestSubmit();
  });
  byId('addPage').addEventListener('click', () => {
    note.focus();
    note.value = [note.value.trimEnd(), `Found on ${page.url ?? ''}`].filter(Boolean).join('\n');
    draft.note = note.value;
    draw();
    void remember();
  });
  byId('addTask').addEventListener('click', () => unfold('task', () => taskTitle));
  byId('addTags').addEventListener('click', () => {
    unfold('tag', () => tagName);
    void readLibrary();
  });
  byId('addMore').addEventListener('click', () => {
    unfold('more', () => (MORE.map((part) => moreInputs[part]).find((input) => !input.closest<HTMLElement>('.row')?.hidden) ?? stage));
    if (box) void openMore();
  });
  byId('kind').addEventListener('click', turnKind);
  byId('dropLink').addEventListener('click', () => {
    draft.profile = null;
    changed();
    save.focus();
  });
  for (const input of Object.values(moreInputs)) input.addEventListener('input', takeMore);
  stage.addEventListener('change', () => {
    const pipeline = shape?.pipelines.find(({ stages }) => stages.some(({ id }) => id === stage.value));
    draft.opportunity = pipeline ? { pipelineId: pipeline.id, stageId: stage.value, name: draft.opportunity?.name ?? '' } : null;
    draw();
    void remember();
  });
  deal.addEventListener('input', () => {
    if (draft.opportunity) draft.opportunity.name = deal.value;
    void remember();
  });
  tagName.addEventListener('keydown', (event) => {
    if ((event.key !== 'Enter' && event.key !== ',') || !tagName.value.trim()) return;
    event.preventDefault();
    takeTag();
  });
  tagName.addEventListener('change', takeTag);
  taskTitle.addEventListener('input', () => {
    if (draft.task) draft.task.title = taskTitle.value;
    void remember();
  });
  day.addEventListener('change', () => {
    if (draft.task && day.value) draft.task.day = day.value;
    drawTask();
    void remember();
  });
  byId('findPeople').addEventListener('click', () => void findPeople());
  byId('savePeople').addEventListener('click', () => {
    trouble(null);
    void saveTicked();
  });
  byId('backToPeople').addEventListener('click', back);
  byId('savedBack').addEventListener('click', back);
  client.addEventListener('change', () => void switchClient());
  byId('form').addEventListener('submit', (event) => {
    event.preventDefault();
    void submit();
  });
}

function drawClient(): void {
  const several = place.clients.length > 1;
  byId('where').hidden = several;
  client.hidden = !several;
  byId('where').textContent = clientName();
  client.replaceChildren(
    ...place.clients.map(({ id, name }) => {
      const option = make('option', '', name);
      option.value = id;
      option.selected = id === draft.at;
      return option;
    }),
  );
}

function turnTo(at: string): void {
  for (const row of everyone) {
    if (row.draft !== draft) Object.assign(row.draft, { id: crypto.randomUUID(), at, approvals: {} });
    Object.assign(row, { known: undefined, added: false, problem: null });
  }
  Object.assign(draft, { id: crypto.randomUUID(), at, existing: null, adds: {}, approvals: {}, opportunity: null, more: null, fields: {}, lines: [] });
  shape = null;
  if (box === 'more') box = null;
  matches = [];
  alike = [];
  library = [];
  checked = '';
  editing = false;
  glances.clear();
  showRead();
}

async function switchClient(): Promise<void> {
  const chosen = place.clients.find(({ id }) => id === client.value);
  if (!chosen || draft.saving || listBusy()) return drawClient();
  client.disabled = save.disabled = true;
  const answer = await ask('move', { client: chosen });
  client.disabled = save.disabled = false;
  if (!answer.ok) {
    drawClient();
    trouble(answer.problem);
    again = () => trouble(null);
    return;
  }
  place = answer.value;
  trouble(null);
  wear(place);
  turnTo(place.subAccountId);
  if (!byId('people').hidden) return listEveryone();
  draw();
  void remember();
  if (draft.tags) void readLibrary();
  void check();
}

async function refreshPlace(): Promise<void> {
  const answer = await ask('refresh', {});
  if (answer.ok) {
    place = answer.value;
    wear(place);
    const moved = place.subAccountId !== draft.at && !draft.saving && !listBusy();
    if (moved) turnTo(place.subAccountId);
    drawClient();
    if (moved && !byId('people').hidden) void listEveryone();
    if (!draft.saving && byId('saved').hidden) draw();
  } else if (byId('trouble').hidden) {
    trouble(answer.problem);
    again = () => {
      trouble(null);
      void refreshPlace().then(check);
    };
  }
  if (!can('contacts.upsert') && answer.ok) trouble({ trouble: 'not-allowed', message: `It can look people up in ${place.brand}, not add them. Ask whoever made it to let it create Contacts.` });
}

async function open(): Promise<void> {
  byId('settings').addEventListener('click', () => void openSettings());
  byId('start').addEventListener('click', () => void openSettings());
  const connected = await ask('place', {});
  if (!connected.ok || !connected.value) {
    void takePicked();
    byId('welcome').hidden = false;
    byId('start').focus();
    return;
  }
  place = connected.value;
  wear(place);
  const picked = await takePicked();
  page = picked?.tab ?? (await chrome.tabs.query({ active: true, currentWindow: true }))[0] ?? {};
  const linked = picked?.link ? { selected: { text: '', links: [picked.link] }, closed: false } : null;
  const [{ selected, closed }, kept] = await Promise.all([linked ?? selection(), chrome.storage.session.get(KEPT)]);
  const before = kept[KEPT] as Draft | undefined;
  const same = before?.page === (page.url ?? '') && (selected === null || wordsOf(selected) === before.selected);
  if (before && same && (selected || !isBlank(before))) draft = before;
  else {
    const from = selected || closed ? null : await pageItself();
    draft = newDraft(selected, from?.person, from);
  }
  if (draft.at !== place.subAccountId && !draft.saving) turnTo(place.subAccountId);
  pageClosed = closed;
  emptyWords = closed
    ? "This page can't be read. Type or paste their details."
    : selected
      ? 'No email or phone in what you selected. Add one below.'
      : 'Highlight their details first, or type or paste them here.';
  listen();
  const several = selected && !draft.saving ? peopleIn(selected) : [];
  if (several.length > 1) {
    drawClient();
    list(several);
    void refreshPlace();
    return;
  }
  byId('form').hidden = false;
  status('quiet', emptyWords);
  drawClient();
  if (!draft.saving) showRead();
  if (draft.read && draft.more) box ??= 'more';
  draw();
  if (draft.tags?.length) void readLibrary();
  if (draft.opportunity || draft.more) void readShape().then(draw);
  if (draft.saving) {
    await send();
    return;
  }
  if (draft.email || draft.phone || draft.profile) save.focus();
  else field(draft.firstName ? 'email' : 'firstName').focus();
  void refreshPlace();
  void check();
}

void open();
