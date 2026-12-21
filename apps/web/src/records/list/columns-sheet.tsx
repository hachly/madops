// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Button, Checkbox, cn, Icon, Input, Sheet, SheetContent, SheetTrigger } from '@mados/ui';
import { Link } from '@tanstack/react-router';
import { ChevronDown, ChevronUp, Columns3, GripVertical, Lock, Plus, Search } from 'lucide-react';
import { useState } from 'react';
import { useApp } from '../../app-context.tsx';
import type { FieldRef } from '../values.tsx';
import { matchesField, type FieldGroup } from './field-groups.ts';

export interface ColumnsSheetProps {
  subAccountId: string;
  groups: readonly FieldGroup[];
  shown: readonly string[];
  nameLabel: string;
  labelOf: (ref: FieldRef) => string;
  canAddField: boolean;
  onApply: (keys: string[]) => void;
}

export function ColumnsSheet({ subAccountId, groups, shown, nameLabel, labelOf, canAddField, onApply }: ColumnsSheetProps) {
  const { t } = useApp();
  const [open, setOpen] = useState(false);
  const [keys, setKeys] = useState<string[]>([...shown]);
  const [query, setQuery] = useState('');
  const [dragging, setDragging] = useState<number | null>(null);
  const all = groups.flatMap((group) => group.fields);
  const refOf = (key: string) => all.find((ref) => ref.field.key === key);
  const labelFor = (key: string) => {
    const ref = refOf(key);
    return ref ? labelOf(ref) : key;
  };

  const move = (from: number, to: number) =>
    setKeys((current) => {
      if (to < 0 || to >= current.length || from === to) return current;
      const next = [...current];
      const [key] = next.splice(from, 1);
      if (key !== undefined) next.splice(to, 0, key);
      return next;
    });

  const inTable = keys.map((key, index) => ({ key, index })).filter(({ key }) => matchesField(labelFor(key), query));
  const toAdd = groups
    .map((group) => ({ ...group, fields: group.fields.filter((ref) => !keys.includes(ref.field.key) && matchesField(labelOf(ref), query)) }))
    .filter((group) => group.fields.length > 0);

  return (
    <Sheet
      open={open}
      onOpenChange={(next) => {
        if (next) {
          setKeys([...shown]);
          setQuery('');
        }
        setOpen(next);
      }}
    >
      <SheetTrigger asChild>
        <Button variant="ghost" className="text-small-medium" data-testid="columns-button">
          <Icon icon={Columns3} size="sm" />
          {t('records.columns.button')}
        </Button>
      </SheetTrigger>
      <SheetContent title={t('records.columns.button')} closeLabel={t('shell.close')} className="w-100" data-testid="columns-drawer">
        <div className="relative">
          <Icon icon={Search} size="sm" className="pointer-events-none absolute start-2.5 top-1/2 -translate-y-1/2 text-text-muted" />
          <Input type="search" className="ps-8" aria-label={t('records.fields.search')} placeholder={t('records.fields.search')} value={query} onChange={(e) => setQuery(e.target.value)} />
        </div>
        <div className="-mx-4 flex min-h-0 flex-1 flex-col gap-4 overflow-y-auto px-4">
          <section aria-labelledby="columns-in-table" className="flex flex-col gap-1">
            <h3 id="columns-in-table" className="text-body-medium text-text">
              {t('records.columns.inTable')}
            </h3>
            <ul className="flex flex-col">
              <li className="flex h-9 items-center gap-2 px-1 text-body text-text-secondary">
                <span className="size-icon-sm shrink-0" aria-hidden />
                <Checkbox checked disabled aria-label={nameLabel} />
                <span className="min-w-0 flex-1 truncate">{nameLabel}</span>
                <Icon icon={Lock} size="sm" className="text-text-muted" />
              </li>
              {inTable.map(({ key, index }) => {
                const id = `column-${key}`;
                const label = labelFor(key);
                return (
                  <li
                    key={key}
                    draggable
                    onDragStart={() => setDragging(index)}
                    onDragEnd={() => setDragging(null)}
                    onDragOver={(e) => {
                      e.preventDefault();
                      if (dragging !== null && dragging !== index) {
                        move(dragging, index);
                        setDragging(index);
                      }
                    }}
                    className={cn('group flex h-9 items-center gap-2 rounded-sm px-1 text-body text-text hover:bg-hover', dragging === index && 'bg-hover')}
                  >
                    <Icon icon={GripVertical} size="sm" className="shrink-0 cursor-grab text-text-muted" />
                    <Checkbox id={id} checked onCheckedChange={() => setKeys((current) => current.filter((k) => k !== key))} />
                    <label htmlFor={id} className="min-w-0 flex-1 truncate">
                      {label}
                    </label>
                    <span className="flex items-center opacity-0 group-focus-within:opacity-100 group-hover:opacity-100">
                      <Button variant="ghost" size="icon-sm" aria-label={t('records.columns.moveUp', { field: label })} disabled={index === 0} onClick={() => move(index, index - 1)}>
                        <Icon icon={ChevronUp} size="sm" />
                      </Button>
                      <Button variant="ghost" size="icon-sm" aria-label={t('records.columns.moveDown', { field: label })} disabled={index === keys.length - 1} onClick={() => move(index, index + 1)}>
                        <Icon icon={ChevronDown} size="sm" />
                      </Button>
                    </span>
                  </li>
                );
              })}
            </ul>
          </section>
          <section aria-labelledby="columns-to-add" className="flex flex-col gap-2">
            <h3 id="columns-to-add" className="text-body-medium text-text">
              {t('records.columns.add')}
            </h3>
            <div className="flex flex-col overflow-hidden rounded-md border border-border">
              {toAdd.map((group) => (
                <section key={group.id} aria-label={group.label}>
                  <h4 className="border-b border-border bg-surface-subtle px-3 py-2 text-small-medium text-text-secondary">{group.label}</h4>
                  <ul className="flex flex-col">
                    {group.fields.map((ref) => {
                      const id = `column-${ref.field.key}`;
                      return (
                        <li key={ref.field.key} className="flex h-9 items-center gap-2 border-b border-border px-3 text-body text-text last:border-b-0 hover:bg-hover">
                          <Checkbox id={id} checked={false} onCheckedChange={() => setKeys((current) => [...current, ref.field.key])} />
                          <label htmlFor={id} className="min-w-0 flex-1 truncate">
                            {labelOf(ref)}
                          </label>
                        </li>
                      );
                    })}
                  </ul>
                </section>
              ))}
              {toAdd.length === 0 ? <p className="px-3 py-4 text-body text-text-muted">{t('records.fields.none')}</p> : null}
            </div>
          </section>
        </div>
        <footer className="-mx-4 -mb-4 flex items-center gap-2 border-t border-border px-4 py-3">
          {canAddField ? (
            <Button asChild variant="ghost" className="me-auto text-text-accent hover:text-text-accent">
              <Link to="/s/$subAccountId/settings/$section" params={{ subAccountId, section: 'custom-fields' }} data-testid="columns-add-field">
                <Icon icon={Plus} size="sm" />
                {t('records.columns.addField')}
              </Link>
            </Button>
          ) : (
            <span className="me-auto" />
          )}
          <Button variant="secondary" size="lg" onClick={() => setOpen(false)}>
            {t('records.cancel')}
          </Button>
          <Button
            variant="primary"
            size="lg"
            onClick={() => {
              onApply(keys);
              setOpen(false);
            }}
            data-testid="columns-apply"
          >
            {t('records.columns.apply')}
          </Button>
        </footer>
      </SheetContent>
    </Sheet>
  );
}
