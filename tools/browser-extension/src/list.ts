// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: MIT

import type { Problem } from './api.ts';
import { phoneOf } from './extract.ts';
import { ask, type Draft, type Found } from './messages.ts';
import { byId, icon, initials, make, toneOf } from './page.ts';

export interface Row {
  draft: Draft;
  ticked: boolean;
  known: Found | null | undefined;
  added: boolean;
  problem: Problem | null;
}

export interface Around {
  client(): string;
  may: { look: boolean; add: boolean };
  edit(row: Row): void;
  open(contact: Found): void;
  trouble(problem: Problem, again: () => void): void;
}

let rows: Row[] = [];
let around: Around;
let saving = false;

export const rowsOf = (drafts: Draft[]): Row[] => drafts.map((draft) => ({ draft, ticked: false, known: undefined, added: false, problem: null }));

export async function showList(shown: Row[], given: Around): Promise<void> {
  [rows, around] = [shown, given];
  byId('people').hidden = false;
  drawList();
  await look();
}

async function look(): Promise<void> {
  const unknown = rows.filter((row) => row.known === undefined);
  const [first] = unknown;
  if (!first || !around.may.look) return;
  const people = unknown.map(({ draft }) => ({ email: draft.email.trim(), phone: phoneOf(draft.phone) ?? '' }));
  const { at } = first.draft;
  const answer = await ask('findEach', { at, people });
  if (!answer.ok) return around.trouble(answer.problem, () => void look());
  for (const [n, row] of unknown.entries()) {
    if (row.draft.at !== at || row.known !== undefined) continue;
    row.known = answer.value[n] ?? null;
    if (row.known) row.ticked = false;
  }
  drawList();
}

const nameOf = (draft: Draft): string => `${draft.firstName} ${draft.lastName}`.trim();

function drawRow(row: Row): HTMLElement {
  const { draft, known } = row;
  const name = known?.name ?? nameOf(draft);
  const avatar = make('span', 'avatar', initials(name) || icon('person'));
  avatar.dataset['tone'] = toneOf(name);
  avatar.setAttribute('aria-hidden', 'true');
  const details = [draft.email, draft.phone].filter(Boolean);
  const words = make('span', 'who', name || (details[0] ?? ''), make('small', '', (name ? details : details.slice(1)).join(' · ')));
  words.dir = 'auto';
  if (known) {
    const open = make('button', 'badge', row.added ? 'Saved' : 'Already in', icon('open'));
    open.type = 'button';
    open.toggleAttribute('data-added', row.added);
    open.setAttribute('aria-label', `${row.added ? 'Saved' : 'Already a Contact'}: open ${known.name}`);
    open.addEventListener('click', () => around.open(known));
    return make('li', 'person', avatar, words, open);
  }
  if (row.problem) words.append(make('small', 'failed', row.problem.message));
  const tick = make('input', '');
  tick.type = 'checkbox';
  tick.checked = row.ticked;
  tick.disabled = saving || !around.may.add;
  tick.addEventListener('change', () => {
    row.ticked = tick.checked;
    drawFoot();
  });
  const edit = make('button', 'quiet', icon('edit'));
  edit.type = 'button';
  edit.disabled = saving;
  edit.setAttribute('aria-label', `Edit ${name || (details[0] ?? '')}`);
  edit.title = 'Edit';
  edit.addEventListener('click', () => {
    byId('people').hidden = true;
    around.edit(row);
  });
  return make('li', 'person', edit, make('label', '', avatar, words, tick));
}

function drawFoot(): void {
  const chosen = rows.filter((row) => row.ticked && !row.known).length;
  const button = byId<HTMLButtonElement>('savePeople');
  button.disabled = chosen === 0;
  button.setAttribute('aria-busy', String(saving));
  button.textContent = saving ? `Saving… ${chosen} to go` : chosen === 0 ? 'Tick who to save' : `Save ${chosen} ${chosen === 1 ? 'Contact' : 'Contacts'}`;
}

function drawList(): void {
  const added = rows.filter((row) => row.added).length;
  byId('peopleCount').textContent = `${rows.length} people here`;
  byId('peopleHint').textContent = added > 0 ? `${added} saved to ${around.client()}.` : `Tick who to add to ${around.client()}.`;
  const at = document.activeElement instanceof HTMLInputElement ? [...byId('peopleList').querySelectorAll('input')].indexOf(document.activeElement) : -1;
  byId('peopleList').replaceChildren(...rows.map(drawRow));
  if (at >= 0) byId('peopleList').querySelectorAll('input')[at]?.focus();
  drawFoot();
}

export async function saveTicked(): Promise<void> {
  if (saving) return;
  saving = true;
  drawList();
  for (const row of rows.filter((one) => one.ticked && !one.known)) {
    row.problem = null;
    const answer = await ask('save', { draft: row.draft });
    if (answer.ok) {
      Object.assign(row, { known: answer.value.contact, added: answer.value.outcome === 'created', ticked: false });
    } else if (answer.problem.trouble === 'refused' || answer.problem.trouble === 'approval') {
      if (answer.problem.approvalId) row.draft.approvals['contact'] = answer.problem.approvalId;
      row.problem = answer.problem;
    } else {
      around.trouble(answer.problem, () => void saveTicked());
      break;
    }
    drawList();
  }
  saving = false;
  drawList();
}

export const listBusy = (): boolean => saving;
