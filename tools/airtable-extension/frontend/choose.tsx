// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: MIT

import type { Base, Field, Table, View } from '@airtable/blocks/base/models';
import { useCursor, useLoadable, useRecords, useWatchable } from '@airtable/blocks/base/ui';
import { Suspense, useEffect, useReducer, useState } from 'react';
import { PART_NAMES, canSend, fieldsOf, matchIn, rowOf, sharedCount, suggestedMatch } from './contacts.ts';
import type { Match, Part, Row } from './contacts.ts';
import { Icon, Labelled, Note, count } from './parts.tsx';
import type { TableChoice } from './saved.ts';

export interface Plan {
  table: Table;
  viewName: string;
  match: Match;
  writeTo: Field | null;
  rows: Row[];
  leftOut: number;
  shared: number;
  replaced: number;
}

interface Props {
  base: Base;
  tableId: string | undefined;
  choices: { [tableId: string]: TableChoice } | undefined;
  problem: string | null;
  busy: boolean;
  onChange: (tableId: string, choice: TableChoice) => void;
  onReview: (plan: Plan) => void;
}

export function choiceFor(table: Table, saved: TableChoice | undefined): TableChoice {
  const view = (saved?.viewId ? table.getViewByIdIfExists(saved.viewId) : null) ?? table.views[0] ?? null;
  const match = saved ? matchIn(table, saved.match) : suggestedMatch(table);
  const writeTo = saved?.writeTo ? table.getFieldByIdIfExists(saved.writeTo) : null;
  return { viewId: view?.id ?? null, match, writeTo: writeTo && !fieldsOf(match).includes(writeTo.id) ? writeTo.id : null };
}

export function Choose({ base, tableId, choices, problem, busy, onChange, onReview }: Props) {
  const cursor = useCursor();
  const table = (tableId ? base.getTableByIdIfExists(tableId) : null) ?? (cursor.activeTableId ? base.getTableByIdIfExists(cursor.activeTableId) : null) ?? base.tables[0];
  if (!table) return <Note tone="info">This base has no tables yet.</Note>;
  const choice = choiceFor(table, choices?.[table.id]);
  const view = choice.viewId ? table.getViewByIdIfExists(choice.viewId) : null;
  const change = (next: Partial<TableChoice>): void => onChange(table.id, { ...choice, ...next });
  return (
    <>
      <section className="card">
        <h2>Which records?</h2>
        <div className="pair">
          <Labelled label="Table">
            <select
              value={table.id}
              onChange={(e) => {
                const to = base.getTableByIdIfExists(e.target.value);
                if (to) onChange(to.id, choiceFor(to, choices?.[to.id]));
              }}
            >
              {base.tables.map((t) => <option key={t.id} value={t.id}>{t.name}</option>)}
            </select>
          </Labelled>
          <Labelled label="View">
            <select value={view?.id ?? ''} onChange={(e) => change({ viewId: e.target.value })}>
              {table.views.map((v) => <option key={v.id} value={v.id}>{v.name}</option>)}
            </select>
          </Labelled>
        </div>
      </section>
      <Matching key={table.id} table={table} match={choice.match} writeTo={choice.writeTo} onChange={change} />
      {view ? (
        <Suspense fallback={<section className="card"><p className="muted">Reading your records…</p></section>}>
          <Ready key={view.id} table={table} view={view} choice={choice} problem={problem} busy={busy} onReview={onReview} />
        </Suspense>
      ) : (
        <Note tone="info">This table has no view you can use.</Note>
      )}
    </>
  );
}

function FieldSelect({ table, value, none, fields = table.fields, onChange }: { table: Table; value: string | null | undefined; none: string; fields?: Field[]; onChange: (id: string | null) => void }) {
  return (
    <select className={value ? '' : 'unset'} value={value ?? ''} onChange={(e) => onChange(e.target.value || null)}>
      <option value="">{none}</option>
      {fields.map((f) => <option key={f.id} value={f.id}>{f.name}</option>)}
    </select>
  );
}

function Matching({ table, match, writeTo, onChange }: { table: Table; match: Match; writeTo: string | null; onChange: (next: Partial<TableChoice>) => void }) {
  const [apart, setApart] = useState(Boolean(match.firstName ?? match.lastName));
  const parts: Part[] = ['email', 'phone', ...(apart ? (['firstName', 'lastName'] as const) : (['fullName'] as const)), 'companyName', 'tags'];
  const set = (part: Part, id: string | null): void => {
    const next = { ...match };
    if (id) next[part] = id;
    else delete next[part];
    onChange({ match: next });
  };
  const switchNames = (): void => {
    const { fullName, firstName, lastName, ...rest } = match;
    const kept = fullName ?? firstName ?? lastName;
    onChange({ match: kept ? { ...rest, [apart ? 'fullName' : 'firstName']: kept } : rest });
    setApart(!apart);
  };
  const textFields = table.fields.filter((f) => String(f.type) === 'singleLineText' && !f.isComputed && !fieldsOf(match).includes(f.id));
  return (
    <section className="card">
      <h2>Match your fields</h2>
      <div className="matches">
        <div className="match head"><span>In Airtable</span><span /><span>In madOps</span></div>
        {parts.map((part) => (
          <label className="match" key={part}>
            <FieldSelect table={table} value={match[part]} none="Don’t send" onChange={(id) => set(part, id)} />
            <Icon name="arrow" />
            <span className="target">{PART_NAMES[part]}</span>
          </label>
        ))}
      </div>
      <button className="link" type="button" onClick={switchNames}>{apart ? 'The name is in one field' : 'First and last name are in two fields'}</button>
      <div className="rule" />
      <Labelled label="Save the Contact ID in" hint={textFields.length > 0 ? 'Optional. Each Contact’s ID is written into this field.' : 'Optional. Add a single line text field for it to this table.'}>
        <FieldSelect table={table} value={writeTo} none="Don’t save it" fields={textFields} onChange={(id) => onChange({ writeTo: id })} />
      </Labelled>
    </section>
  );
}

function Ready({ table, view, choice, problem, busy, onReview }: { table: Table; view: View; choice: TableChoice; problem: string | null; busy: boolean; onReview: (plan: Plan) => void }) {
  const { match } = choice;
  const cursor = useCursor();
  useLoadable(cursor);
  useWatchable(cursor, ['selectedRecordIds', 'activeTableId']);
  const records = useRecords(view, { fields: fieldsOf(match) });
  const [onlySelected, setOnlySelected] = useState(false);
  const [, readAgain] = useReducer((times: number) => times + 1, 0);
  useEffect(readAgain, [readAgain]);
  const read = () => {
    const all = records.map((record) => rowOf(table, record, match));
    const selectedIds = new Set(cursor.activeTableId === table.id ? cursor.selectedRecordIds : []);
    const selected = all.filter((row) => selectedIds.has(row.recordId));
    const picked = onlySelected && selected.length > 0 ? selected : all;
    const rows = picked.filter(canSend);
    return { all, selected, picked, rows, leftOut: picked.length - rows.length };
  };
  const { all, selected, picked, rows, leftOut } = read();
  const sample = rows[0];
  const matched = Boolean(match.email ?? match.phone);

  const review = (): void => {
    const writeTo = choice.writeTo ? table.getFieldByIdIfExists(choice.writeTo) : null;
    const now = read();
    if (now.rows.length === 0) return readAgain();
    onReview({ table, viewName: view.name, match, writeTo, rows: now.rows, leftOut: now.leftOut, shared: sharedCount(now.rows), replaced: 0 });
  };

  return (
    <section className="card">
      {selected.length > 0 ? (
        <div className="segments" role="group" aria-label="Which records to send">
          <button type="button" aria-pressed={!onlySelected} onClick={() => setOnlySelected(false)}>All in this view ({all.length.toLocaleString()})</button>
          <button type="button" aria-pressed={onlySelected} onClick={() => setOnlySelected(true)}>Selected ({selected.length.toLocaleString()})</button>
        </div>
      ) : null}
      {sample ? (
        <div className="sample">
          <small>First Contact</small>
          <span className="avatar">{sample.label.slice(0, 1).toUpperCase()}</span>
          <div>
            <strong>{sample.label}</strong>
            <span>{[sample.input.email, sample.input.phone, sample.input.companyName].filter(Boolean).filter((text) => text !== sample.label).join(' · ')}</span>
            {sample.input.tags ? <span className="tags">{sample.input.tags.slice(0, 6).map((tag) => <em key={tag}>{tag}</em>)}</span> : null}
          </div>
        </div>
      ) : null}
      {!matched ? <Note tone="info">Match an email or phone field. madOps finds each Contact by one of them.</Note> : null}
      {matched && picked.length === 0 ? <Note tone="info">This view has no records.</Note> : null}
      {matched && leftOut > 0 ? <Note tone="info">{count(leftOut, 'record has', 'records have')} no email or phone and won’t be sent.</Note> : null}
      {problem ? <Note tone="danger">{problem}</Note> : null}
      <button className="primary" type="button" disabled={rows.length === 0 || busy} onClick={review}>{busy ? 'Checking…' : rows.length > 0 ? `Review ${count(rows.length, 'record')}` : 'Review'}</button>
    </section>
  );
}
