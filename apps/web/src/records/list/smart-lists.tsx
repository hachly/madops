// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Button, cn, Dialog, DialogContent, FieldRow, Icon, Input, Menu, MenuContent, MenuItem, MenuLabel, MenuSeparator, MenuTrigger } from '@mados/ui';
import { Check, ChevronDown, Plus, Save, Settings2 } from 'lucide-react';
import { useEffect, useState } from 'react';
import { useApi } from '../../api/api-context.tsx';
import type { ToolOutput } from '../../api/tools.generated.ts';
import { ToolCallError } from '../../api/tools.ts';
import { useApp } from '../../app-context.tsx';
import type { Condition, Filter, RecordKindConfig, Sort } from '../types.ts';
import type { FilterDraft } from './filter-builder.tsx';

export type SmartList = ToolOutput<'records.smart-lists.list'>['smartLists'][number];

export function draftOf(filter: unknown): FilterDraft | null {
  if (filter === null || filter === undefined) return { match: 'all', conditions: [] };
  if (!isFilter(filter)) return null;
  const isCondition = (f: Filter): f is Condition => 'field' in f;
  if (isCondition(filter)) return { match: 'all', conditions: [filter] };
  const [match, list] = 'all' in filter ? (['all', filter.all] as const) : (['any', filter.any] as const);
  return list.every(isCondition) ? { match, conditions: list } : null;
}

export function isFilter(value: unknown): value is Filter {
  if (typeof value !== 'object' || value === null) return false;
  if ('all' in value) return Array.isArray(value.all);
  if ('any' in value) return Array.isArray(value.any);
  return 'field' in value && typeof value.field === 'string' && 'op' in value && typeof value.op === 'string';
}

export interface SaveSmartListDialogProps {
  open: boolean;
  kind: RecordKindConfig;
  current: SmartList | null;
  asNew?: boolean;
  query: { filter: Filter | null; columns: string[]; sort: Sort[]; inDraft: boolean };
  onClose: (saved: SmartList | null) => void;
}

export function SaveSmartListDialog({ open, kind, current, asNew = false, query, onClose }: SaveSmartListDialogProps) {
  const { t } = useApp();
  const api = useApi();
  const mine = !asNew && current !== null && current.ownerId === api.session.userId;
  const [name, setName] = useState('');
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);

  useEffect(() => {
    if (open) {
      setName(mine && current ? current.name : '');
      setError(null);
    }
  }, [open, mine, current]);

  const save = async () => {
    setBusy(true);
    try {
      const filters = (query.inDraft ? [query.filter] : [current?.filter, query.filter]).filter(isFilter);
      const filter = filters.length === 0 ? null : filters.length === 1 ? (filters[0] ?? null) : { all: filters };
      const saved = await api.call('records.smart-lists.save', {
        ...(mine && current ? { id: current.id } : {}),
        name: name.trim(),
        kind: kind.kind,
        filter,
        columns: query.columns,
        sort: query.sort,
      });
      onClose(saved);
    } catch (caught) {
      setError(caught instanceof ToolCallError ? (caught.fieldMessage('name') ?? caught.message) : String(caught));
    } finally {
      setBusy(false);
    }
  };

  return (
    <Dialog open={open} onOpenChange={(next) => (next ? null : onClose(null))}>
      <DialogContent
        title={mine ? t('records.smartLists.update') : t('records.smartLists.save')}
        closeLabel={t('shell.close')}
      >
        <form
          className="flex flex-col gap-3"
          onSubmit={(e) => {
            e.preventDefault();
            if (name.trim()) void save();
          }}
        >
          <FieldRow label={t('records.smartLists.name')} htmlFor="smart-list-name" error={error}>
            <Input id="smart-list-name" autoFocus value={name} aria-invalid={error ? true : undefined} onChange={(e) => setName(e.target.value)} />
          </FieldRow>
          <div className="flex justify-end gap-2">
            <Button variant="ghost" onClick={() => onClose(null)}>
              {t('records.cancel')}
            </Button>
            <Button variant="primary" type="submit" disabled={!name.trim() || busy}>
              {t('records.save')}
            </Button>
          </div>
        </form>
      </DialogContent>
    </Dialog>
  );
}

const TABS = 5;

export interface SmartListTabsProps {
  allLabel: string;
  allMenuLabel: string;
  lists: readonly SmartList[];
  openId: string | null;
  onOpen: (list: SmartList | null) => void;
  onAdd: (() => void) | null;
  onSave: (() => void) | null;
  onManage: () => void;
  compactViews?: boolean;
  views?: { items: readonly { id: string; label: string }[]; current: string; onChange: (id: string) => void };
}

export function SmartListTabs({ allLabel, allMenuLabel, lists, openId, onOpen, onAdd, onSave, onManage, views, compactViews = false }: SmartListTabsProps) {
  const { t } = useApp();
  const first = lists.slice(0, TABS);
  const open = lists.find((list) => list.id === openId);
  const tabs = open && !first.includes(open) ? [...first, open] : first;
  const currentView = views?.items.find((view) => view.id === views.current);
  const selectView = (id: string) => {
    if (id === views?.current) onOpen(null);
    else views?.onChange(id);
  };
  const tab = (key: string, label: string, current: boolean, onClick: () => void) => (
    <button
      key={key}
      type="button"
      aria-pressed={current}
      onClick={onClick}
      className={cn(
        '-mb-px inline-flex h-11 max-w-60 shrink-0 items-center border-b-2 px-3 text-body-medium whitespace-nowrap transition-colors',
        current ? 'border-accent text-text-accent' : 'border-transparent text-text-secondary hover:text-text',
      )}
    >
      <span className="truncate">{label}</span>
    </button>
  );
  return (
    <div className={cn('@container/lists flex min-w-0 flex-1 basis-full items-center gap-1 md:basis-0', compactViews && 'basis-0')} role="group" aria-label={t('records.smartLists.title')} data-testid="smart-list-tabs">
      <div className={cn('flex min-w-0 flex-1 items-center gap-1 overflow-x-auto', compactViews && 'hidden')}>
        {views ? views.items.map((v) => tab(`view:${v.id}`, v.label, openId === null && v.id === views.current, () => selectView(v.id))) : tab('all', allLabel, openId === null, () => onOpen(null))}
        {tabs.map((list) => tab(list.id, list.name, list.id === openId, () => onOpen(list)))}
        {onAdd ? (
          <>
            <span aria-hidden className="mx-2 h-5 w-px shrink-0 bg-border" />
            <Button variant="ghost" size="sm" className="shrink-0" onClick={onAdd} data-testid="smart-list-save">
              <Icon icon={Save} size="sm" />
              <span className="@max-xs/lists:sr-only">{t('records.smartLists.save')}</span>
            </Button>
          </>
        ) : null}
      </div>
      <Menu>
        <MenuTrigger asChild>
          <Button variant="ghost" size="sm" className={cn('shrink-0', compactViews && 'h-control max-w-full')} data-testid="smart-lists">
            {compactViews ? <span className="truncate">{open?.name ?? currentView?.label ?? allLabel}</span> : null}
            <span className={compactViews ? 'sr-only' : undefined}>{t('records.smartLists.title')}</span>
            <Icon icon={ChevronDown} size="sm" strong />
          </Button>
        </MenuTrigger>
        <MenuContent align="start" className="max-h-96 overflow-y-auto">
          {compactViews && views ? (
            views.items.map((view) => (
              <MenuItem key={view.id} onSelect={() => selectView(view.id)}>
                <span className="min-w-0 flex-1 truncate">{view.label}</span>
                {openId === null && view.id === views.current ? <Icon icon={Check} size="sm" className="text-text-accent" /> : null}
              </MenuItem>
            ))
          ) : (
            <MenuItem onSelect={() => onOpen(null)}>
              <span className="min-w-0 flex-1 truncate">{allMenuLabel}</span>
              {openId === null ? <Icon icon={Check} size="sm" className="text-text-accent" /> : null}
            </MenuItem>
          )}
          {lists.length ? (
            <>
              <MenuSeparator />
              <MenuLabel>{t('records.smartLists.title')}</MenuLabel>
            </>
          ) : null}
          {lists.map((list) => (
            <MenuItem key={list.id} onSelect={() => onOpen(list)}>
              <span className="min-w-0 flex-1 truncate">{list.name}</span>
              {list.id === openId ? <Icon icon={Check} size="sm" className="text-text-accent" /> : null}
            </MenuItem>
          ))}
          <MenuSeparator />
          {compactViews && onAdd ? (
            <MenuItem onSelect={onAdd}>
              <Icon icon={Plus} size="sm" />
              {t('records.smartLists.add')}
            </MenuItem>
          ) : null}
          {onSave && open ? (
            <MenuItem onSelect={onSave} data-testid="smart-list-update">
              <Icon icon={Save} size="sm" />
              {t('records.smartLists.saveChanges', { name: open.name })}
            </MenuItem>
          ) : null}
          <MenuItem onSelect={onManage} data-testid="smart-lists-manage">
            <Icon icon={Settings2} size="sm" />
            {t('records.smartLists.manage')}
          </MenuItem>
        </MenuContent>
      </Menu>
    </div>
  );
}
