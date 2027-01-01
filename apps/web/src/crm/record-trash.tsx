// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { displayPhone } from '@mados/shared/phone';
import { Button, Checkbox, EmptyState, Icon, Input, Menu, MenuContent, MenuItem, MenuTrigger, Mono, Notice, PageHeader, Skeleton } from '@mados/ui';
import { Link, useParams, useSearch } from '@tanstack/react-router';
import { ChevronLeft, ChevronRight, Eraser, MoreHorizontal, RotateCcw, Search, SearchX, Trash2, Undo2 } from 'lucide-react';
import { useEffect, useState } from 'react';
import { searchFilter, useListSearch } from '../shared/list-search.ts';
import { useApi, useNamedToolQuery, useOptionalApi, useToolQuery } from '../api/api-context.tsx';
import { ToolCallError } from '../api/tools.ts';
import { useToast } from '../shell/toasts.tsx';
import { useApp } from '../app-context.tsx';
import { mayShow, useMay } from '../shared/may.tsx';
import { ModulePage } from '../pages/module-page.tsx';
import { companyKind, contactKind, customObjectKind, kindWord, opportunityKind } from '../records/kinds.ts';
import { useChange } from '../records/page/side-cards.tsx';
import { mayUndo, undoEntry } from '../records/undo.ts';
import type { RecordKindConfig, RecordRow } from '../records/types.ts';
import { EraseDialog } from './contact-privacy.tsx';

const PAGE_SIZE = 50;
const phoneOf = (row: RecordRow) => (typeof row['phone'] === 'string' ? displayPhone(row['phone']) : null);

export function ContactsTrashScreen() {
  const { subAccountId } = useParams({ from: '/s/$subAccountId/contacts/trash' });
  const api = useOptionalApi();
  if (!api) return <ModulePage module="contacts" />;
  return <RecordTrash key={subAccountId} subAccountId={subAccountId} kind={contactKind} lines={(row) => [row['email'], phoneOf(row)]} erasable />;
}

export function OpportunitiesTrashScreen() {
  const { subAccountId } = useParams({ from: '/s/$subAccountId/opportunities/trash' });
  const api = useOptionalApi();
  const { format } = useApp();
  if (!api) return <ModulePage module="opportunities" />;
  return (
    <RecordTrash
      key={subAccountId}
      subAccountId={subAccountId}
      kind={opportunityKind([])}
      lines={(row) => {
        const value = row['value'] as { amountMicros: number; currency: string } | undefined;
        return [value ? format.micros(value.amountMicros, value.currency) : null];
      }}
    />
  );
}

export function CompaniesTrashScreen() {
  const { subAccountId } = useParams({ from: '/s/$subAccountId/companies/trash' });
  const api = useOptionalApi();
  if (!api) return <ModulePage module="companies" />;
  return <RecordTrash key={subAccountId} subAccountId={subAccountId} kind={companyKind} lines={(row) => [row['domain'], row['email'], phoneOf(row)]} />;
}

export function ObjectsTrashScreen() {
  const { subAccountId } = useParams({ from: '/s/$subAccountId/objects/trash' });
  const api = useOptionalApi();
  if (!api) return null;
  return <ObjectTrash key={subAccountId} subAccountId={subAccountId} />;
}

function ObjectTrash({ subAccountId }: { subAccountId: string }) {
  const search = useSearch({ from: '/s/$subAccountId/objects/trash' });
  const objects = useToolQuery('custom-objects.list', {});
  const object = objects.data?.objects.find((o) => o.key === search.object) ?? objects.data?.objects[0];
  if (objects.error) return <Notice tone="danger" className="m-6" title={objects.error.message} />;
  return object ? <RecordTrash key={object.id} subAccountId={subAccountId} kind={customObjectKind(object)} object={object.key} lines={() => []} /> : null;
}

const mergedInto = (row: RecordRow) => row['mergedInto'] as { id: string | null; name: string | null; entryId: string } | undefined;

interface RecordTrashProps {
  subAccountId: string;
  kind: RecordKindConfig;
  lines: (row: RecordRow) => unknown[];
  object?: string;
  erasable?: boolean;
}

function RecordTrash({ subAccountId, kind, lines: linesOf, object, erasable = false }: RecordTrashProps) {
  const { t, format } = useApp();
  const api = useApi();
  const change = useChange();
  const restoreTool = kind.tools.restore ?? 'contacts.restore';
  const { may, probe } = useMay([restoreTool, 'contacts.erase'], { failedIsNone: true });
  const canRestore = mayShow(may, restoreTool);
  const canErase = erasable && mayShow(may, 'contacts.erase');
  const { query: search, input: searchInput } = useListSearch();
  const [cursors, setCursors] = useState<(string | undefined)[]>([undefined]);
  const [erasing, setErasing] = useState<{ id: string; name: string } | null>(null);
  const [picked, setPicked] = useState<ReadonlySet<string>>(new Set());
  const [restoring, setRestoring] = useState(false);
  const toast = useToast();

  useEffect(() => setCursors([undefined]), [search]);
  useEffect(() => setPicked(new Set()), [search, cursors.length]);

  const filter = searchFilter(search);
  const cursor = cursors[cursors.length - 1];
  const list = useNamedToolQuery<Record<string, unknown> & { count: number; cursor: string | null }>(kind.tools.list, { trash: true, ...kind.scope, ...(filter ? { filter } : {}), ...(cursor ? { cursor } : {}), limit: PAGE_SIZE });
  const rows = (list.data?.[kind.rowsKey] as RecordRow[] | undefined) ?? [];
  const refresh = () => api.cache.invalidate(kind.tools.list, kind.tools.get);
  const nameOf = (row: RecordRow) => kind.name(row) || t('records.unnamed');
  const many = kindWord(t, kind, 'many');
  const back = (
    <>
      <Icon icon={ChevronLeft} size="sm" className="rtl:-scale-x-100" />
      {t('crm.trash.backTo', { records: many })}
    </>
  );

  const toggle = (id: string) =>
    setPicked((now) => {
      const next = new Set(now);
      if (next.has(id)) next.delete(id);
      else next.add(id);
      return next;
    });
  const pickable = rows.filter((r) => !mergedInto(r));
  const allPicked = pickable.length > 0 && pickable.every((r) => picked.has(r.id));

  const restorePicked = async () => {
    setRestoring(true);
    let restored = 0;
    let held = 0;
    const refused: string[] = [];
    const left = new Set<string>();
    const chosen = rows.filter((r) => picked.has(r.id));
    const unlessHeld = restoreTool === 'contacts.restore' && chosen.length > 1;
    for (const row of chosen) {
      try {
        if (unlessHeld) await api.call('contacts.restore', { id: row.id, unlessHeld });
        else await api.call(restoreTool, { id: row.id });
        restored += 1;
      } catch (error) {
        left.add(row.id);
        if (error instanceof ToolCallError && error.fieldMessage('unlessHeld')) held += 1;
        else refused.push(`${nameOf(row)}: ${(error as Error).message}`);
      }
    }
    setRestoring(false);
    setPicked(left);
    refresh();
    const said = [t('crm.trash.restoredManyOf', { count: format.number(restored), records: many }), ...(held ? [t('crm.trash.heldElsewhere', { count: format.number(held) })] : []), ...refused.slice(0, 3)];
    toast({ message: said.join(' · '), ...(left.size ? { tone: 'danger' as const } : {}) });
  };

  const restore = (row: RecordRow) =>
    void change({ tool: restoreTool, input: { id: row.id }, done: t('crm.trash.restored', { name: nameOf(row) }), after: refresh });

  const undoMerge = async (entryId: string) => {
    setRestoring(true);
    try {
      const { conflicts } = await undoEntry(api, entryId);
      toast({ message: conflicts.length ? t('records.undoConflict', { reason: conflicts.map((c) => c.reason).join(' ') }) : t('records.undone') });
    } catch (error) {
      toast({ message: (error as Error).message, tone: 'danger' });
    }
    setRestoring(false);
    refresh();
  };

  return (
    <div className="flex min-h-full flex-col" data-testid={`${kind.module}-trash`}>
      {probe}
      <PageHeader
        title={t('crm.trash.titleOf', { records: many })}
        description={list.data ? t('records.list.count', { count: format.number(list.data.count), records: many }) : null}
        actions={
          <Button variant="ghost" asChild>
            {object === undefined ? (
              <Link to="/s/$subAccountId/$module" params={{ subAccountId, module: kind.module }}>
                {back}
              </Link>
            ) : (
              <Link to="/s/$subAccountId/objects" params={{ subAccountId }} search={{ object }}>
                {back}
              </Link>
            )}
          </Button>
        }
      />
      <div className="flex flex-col gap-3 px-4 py-3 md:px-6">
        <p className="text-body text-text-muted">{t('crm.trash.descriptionOf', { records: many })}</p>
        <div className="relative w-full md:w-72">
          <Icon icon={Search} size="sm" className="pointer-events-none absolute start-2.5 top-1/2 -translate-y-1/2 text-text-muted" />
          <Input type="search" className="ps-8" aria-label={t('crm.trash.searchOf')} placeholder={t('crm.trash.searchOf')} {...searchInput} data-testid="trash-search" />
        </div>
        {list.error ? <Notice tone="danger" title={list.error.message} data-testid="trash-error" /> : null}
        {canRestore && pickable.length ? (
          <div className="flex min-h-control items-center gap-3">
            <Checkbox
              checked={allPicked ? true : picked.size > 0 ? 'indeterminate' : false}
              onCheckedChange={() => setPicked(allPicked ? new Set() : new Set(pickable.map((r) => r.id)))}
              aria-label={t('records.bulk.selectPage')}
              data-testid="trash-pick-all"
            />
            {picked.size ? (
              <Button size="sm" disabled={restoring} onClick={() => void restorePicked()} data-testid="trash-restore-picked">
                <Icon icon={RotateCcw} size="sm" />
                {t('crm.trash.restorePicked', { count: format.number(picked.size) })}
              </Button>
            ) : (
              <span className="text-small text-text-muted">{t('records.bulk.selectPage')}</span>
            )}
          </div>
        ) : null}
      </div>
      <div className="px-4 pb-6 md:px-6">
        {list.loading ? (
          <div className="flex flex-col gap-2 rounded-md border border-border p-3" aria-busy>
            {Array.from({ length: 4 }, (_, i) => (
              <Skeleton key={i} className="w-1/2" />
            ))}
          </div>
        ) : rows.length === 0 && !list.error ? (
          search ? (
            <EmptyState icon={SearchX} title={t('crm.trash.noMatchesOf', { records: many })} />
          ) : (
            <EmptyState icon={Trash2} title={t('crm.trash.empty')} />
          )
        ) : rows.length ? (
          <ul aria-label={t('crm.trash.titleOf', { records: many })} className="flex flex-col rounded-md border border-border" data-testid="trash-list">
            {rows.map((row) => {
              const name = nameOf(row);
              const lines = linesOf(row).filter((v): v is string => typeof v === 'string' && v !== '');
              const merged = mergedInto(row);
              const deletedAt = typeof row['deletedAt'] === 'string' ? row['deletedAt'] : null;
              return (
                <li key={row.id} className="flex items-center gap-3 border-b border-border bg-surface px-3 py-2.5 last:border-b-0" data-testid="trash-row" data-name={name}>
                  {merged && pickable.length ? <span className="size-4 shrink-0" /> : canRestore && !merged ? <Checkbox checked={picked.has(row.id)} onCheckedChange={() => toggle(row.id)} aria-label={t('records.bulk.selectOne', { name })} data-testid="trash-pick" /> : null}
                  <div className="flex min-w-0 flex-1 flex-col gap-0.5">
                    <span className="truncate text-body-medium text-text">{name}</span>
                    {lines.length ? <span className="truncate text-small text-text-secondary">{lines.join(' · ')}</span> : null}
                    {deletedAt ? <Mono className="text-mono-meta text-text-muted">{t('crm.trash.deletedOn', { date: format.date(new Date(deletedAt)) })}</Mono> : null}
                    {merged?.name ? <span className="truncate text-small text-text-muted">{t('crm.trash.mergedInto', { name: merged.name })}</span> : null}
                  </div>
                  {merged ? (
                    mayUndo(api.cache) ? (
                      <Button size="sm" disabled={restoring} onClick={() => void undoMerge(merged.entryId)} data-testid="trash-undo-merge">
                        <Icon icon={Undo2} size="sm" />
                        {t('crm.trash.undoMerge')}
                      </Button>
                    ) : null
                  ) : canRestore ? (
                    <Button size="sm" onClick={() => restore(row)} data-testid="trash-restore">
                      <Icon icon={RotateCcw} size="sm" />
                      {t('crm.trash.restore')}
                    </Button>
                  ) : null}
                  {canErase ? (
                    <Menu>
                      <MenuTrigger asChild>
                        <Button variant="ghost" size="icon-sm" aria-label={t('crm.trash.actions', { name })}>
                          <Icon icon={MoreHorizontal} size="sm" />
                        </Button>
                      </MenuTrigger>
                      <MenuContent align="end">
                        <MenuItem className="text-danger" onSelect={() => setErasing({ id: row.id, name })} data-testid="trash-erase">
                          <Icon icon={Eraser} size="sm" />
                          {t('crm.privacy.erase')}
                        </MenuItem>
                      </MenuContent>
                    </Menu>
                  ) : null}
                </li>
              );
            })}
          </ul>
        ) : null}
        {rows.length && (cursors.length > 1 || list.data?.cursor) ? (
          <nav className="flex items-center justify-end gap-2 pt-3" aria-label={t('records.list.pages')}>
            <Button variant="ghost" size="icon-sm" aria-label={t('records.list.previous')} disabled={cursors.length === 1} onClick={() => setCursors((c) => c.slice(0, -1))}>
              <Icon icon={ChevronLeft} size="sm" strong className="rtl:-scale-x-100" />
            </Button>
            <Button variant="ghost" size="icon-sm" aria-label={t('records.list.next')} disabled={!list.data?.cursor} onClick={() => setCursors((c) => [...c, list.data?.cursor ?? undefined])}>
              <Icon icon={ChevronRight} size="sm" strong className="rtl:-scale-x-100" />
            </Button>
          </nav>
        ) : null}
      </div>
      {canErase ? <EraseDialog contact={erasing} subAccountId={subAccountId} onClose={() => setErasing(null)} onErased={refresh} /> : null}
    </div>
  );
}
