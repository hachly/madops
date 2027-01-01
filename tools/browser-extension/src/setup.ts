// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: MIT

import { ACCESS, subAccountIn, type Problem } from './api.ts';
import { ask, type Client, type Place } from './messages.ts';
import { byId, icon, keysIn, make, shortcut, wear } from './page.ts';

const key = byId<HTMLInputElement>('key');
const go = byId<HTMLButtonElement>('go');
const link = byId<HTMLInputElement>('link');
const clientName = byId<HTMLInputElement>('clientName');
const placeSelect = byId<HTMLSelectElement>('place');
const assignee = byId<HTMLSelectElement>('assignee');

function trouble(id: 'trouble' | 'notice', title: string, detail = ''): void {
  const box = byId(id);
  box.hidden = title === '';
  box.replaceChildren(icon('alert'), make('div', '', make('strong', '', title), detail));
}

function explain(id: 'trouble' | 'notice', problem: Problem): void {
  const titles: Partial<Record<Problem['trouble'], string>> = {
    'wrong-key': "madOps doesn't accept this key",
    offline: "You're offline",
    unreachable: 'No answer from madOps',
    'no-access': 'Your browser is blocking madOps',
  };
  trouble(id, titles[problem.trouble] ?? "That didn't work", problem.trouble === 'wrong-key' ? 'Check that you copied all of it, and that it still exists under Settings, API keys.' : problem.message);
}

function choose(from: Client[]): void {
  byId('places').hidden = from.length === 0;
  byId('placeList').replaceChildren(
    ...from.map(({ id, name }, at) => {
      const pick = make('input', '');
      pick.type = 'radio';
      pick.name = 'place';
      pick.value = id;
      pick.checked = at === 0;
      return make('label', 'choice', make('span', '', name), pick);
    }),
  );
  go.textContent = from.length ? 'Save here' : 'Connect';
  byId('placeList').querySelector('input')?.focus();
}

function need(what: 'client' | 'name' | null): void {
  byId('linkEntry').hidden = what !== 'client';
  byId('nameEntry').hidden = what === null;
  if (what) (what === 'client' ? link : clientName).focus();
}

function busy(on: boolean): void {
  go.setAttribute('aria-busy', String(on));
  key.readOnly = on;
}

async function connect(): Promise<void> {
  if (go.getAttribute('aria-busy') === 'true') return;
  trouble('trouble', '');
  let subAccountId = byId('placeList').querySelector<HTMLInputElement>(':checked')?.value;
  if (!key.value.trim()) {
    trouble('trouble', 'Paste your API key', 'It starts with psk_.');
    key.focus();
    return;
  }
  const [linking, naming] = [!byId('linkEntry').hidden, !byId('nameEntry').hidden];
  try {
    if (linking) subAccountId = subAccountIn(link.value);
  } catch (error) {
    trouble('trouble', 'Check the link', (error as Error).message);
    link.focus();
    return;
  }
  if (naming && !clientName.value.trim()) {
    trouble('trouble', 'Give the Sub-account a name');
    clientName.focus();
    return;
  }
  busy(true);
  const allowed = await chrome.permissions.request(ACCESS).catch(() => false);
  if (!allowed) {
    busy(false);
    trouble('trouble', 'The browser needs your yes', 'Choose Allow, so the extension can reach madOps. It asks for no other site.');
    return;
  }
  const answer = await ask('connect', { key: key.value, ...(subAccountId ? { subAccountId } : {}), ...(naming ? { name: clientName.value } : {}) });
  busy(false);
  if (!answer.ok) return explain('trouble', answer.problem);
  if ('choose' in answer.value) return choose(answer.value.choose);
  if ('need' in answer.value) return need(answer.value.need);
  key.value = link.value = clientName.value = '';
  need(null);
  choose([]);
  await showConnected(answer.value);
  byId('ready').focus();
}

function options(select: HTMLSelectElement, from: Client[], chosen: string): void {
  select.replaceChildren(
    ...from.map(({ id, name }) => {
      const option = make('option', '', name);
      option.value = id;
      option.selected = id === chosen;
      return option;
    }),
  );
}

async function showConnected(place: Place): Promise<void> {
  byId('connect').hidden = true;
  byId('connected').hidden = false;
  byId('brand').textContent = place.brand;
  wear(place);
  const keys = await shortcut();
  if (keys) keysIn(byId('keys'), keys);
  else byId('how').textContent = "Highlight someone's details on any page, then press the madOps button in your toolbar.";
  options(placeSelect, place.clients, place.subAccountId);
  byId('another').hidden = place.reach !== 'some';
  trouble('notice', '');
  const [places, people] = await Promise.all([ask('clients', {}), place.may.includes('tasks.create') && place.may.includes('users.list') ? ask('people', { at: place.subAccountId }) : null]);
  if (!places.ok) return explain('notice', places.problem);
  if (!place.may.includes('contacts.upsert')) trouble('notice', "This key can't add Contacts", 'Ask whoever made it to let it create Contacts, or connect with another.');
  options(placeSelect, places.value, place.subAccountId);
  byId('assigneeEntry').hidden = !people?.ok;
  if (people?.ok) options(assignee, [{ id: '', name: 'Nobody yet' }, ...people.value], place.assignee?.id ?? '');
}

async function moveTo(client: Client): Promise<boolean> {
  const answer = await ask('move', { client });
  if (answer.ok) await showConnected(answer.value);
  else explain('notice', answer.problem);
  return answer.ok;
}

async function addClient(): Promise<void> {
  const [addLink, addName] = [byId<HTMLInputElement>('addLink'), byId<HTMLInputElement>('addName')];
  trouble('notice', '');
  try {
    const id = subAccountIn(addLink.value);
    if (!addName.value.trim()) throw new Error('Give the Sub-account a name.');
    if (!(await moveTo({ id, name: addName.value.trim() }))) return;
  } catch (error) {
    trouble('notice', 'Not added yet', (error as Error).message);
    return;
  }
  addLink.value = addName.value = '';
  adding(false);
  placeSelect.focus();
}

function adding(on: boolean): void {
  byId('add').hidden = !on;
  byId('another').setAttribute('aria-expanded', String(on));
  if (on) byId('addLink').focus();
}

async function open(): Promise<void> {
  byId('connect').addEventListener('submit', (event) => {
    event.preventDefault();
    void connect();
  });
  key.addEventListener('input', () => {
    if (choosing()) choose([]);
    need(null);
  });
  placeSelect.addEventListener('change', () => {
    void moveTo({ id: placeSelect.value, name: placeSelect.selectedOptions[0]?.textContent ?? '' });
  });
  byId('another').addEventListener('click', () => adding(byId('add').hidden === true));
  byId('add').addEventListener('submit', (event) => {
    event.preventDefault();
    void addClient();
  });
  assignee.addEventListener('change', () => {
    const { value, selectedOptions } = assignee;
    void ask('assign', { assignee: value ? { id: value, name: selectedOptions[0]?.textContent ?? '' } : null });
  });
  byId('disconnect').addEventListener('click', () => {
    void ask('disconnect', {}).then(() => {
      byId('connected').hidden = true;
      byId('connect').hidden = false;
      key.focus();
    });
  });
  const connected = await ask('place', {});
  const place = connected.ok ? connected.value : null;
  if (!place) {
    byId('connect').hidden = false;
    key.focus();
    return;
  }
  const fresh = await ask('refresh', {});
  if (!fresh.ok && ['wrong-key', 'no-access', 'disconnected'].includes(fresh.problem.trouble)) {
    byId('connect').hidden = false;
    explain('trouble', fresh.problem);
    key.focus();
    return;
  }
  await showConnected(fresh.ok ? fresh.value : place);
}

const choosing = (): boolean => !byId('places').hidden;

void open();
