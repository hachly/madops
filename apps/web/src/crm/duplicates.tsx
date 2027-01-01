// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Badge, Button, EmptyState, Icon, Notice, PageHeader, Skeleton, Table, TableBody, TableCell, TableHead, TableHeader, TableRow } from '@mados/ui';
import { Link, useParams } from '@tanstack/react-router';
import { ChevronDown, ChevronRight, CopyCheck, GitMerge } from 'lucide-react';
import { Fragment, useMemo, useState } from 'react';
import { useApi, useOptionalApi, useNamedToolQuery } from '../api/api-context.tsx';
import { useApp } from '../app-context.tsx';
import { mayShow, useMay } from '../shared/may.tsx';
import type { MessageKey } from '../i18n/translator.ts';
import { companyKind, contactKind, kindWord } from '../records/kinds.ts';
import { useNamedChange } from '../records/page/side-cards.tsx';
import type { RecordKindConfig, RecordRow } from '../records/types.ts';
import { ModulePage } from '../pages/module-page.tsx';
import { MergeDialog } from './merge-dialog.tsx';
import { MergeManyDialog } from './merge-many-dialog.tsx';

export function ContactDuplicatesScreen() {
  const { subAccountId } = useParams({ from: '/s/$subAccountId/contacts/duplicates' });
  const api = useOptionalApi();
  if (!api) return <ModulePage module="contacts" />;
  return <DuplicatesScreen key={subAccountId} kind={contactKind} subAccountId={subAccountId} />;
}

export function CompanyDuplicatesScreen() {
  const { subAccountId } = useParams({ from: '/s/$subAccountId/companies/duplicates' });
  const api = useOptionalApi();
  if (!api) return <ModulePage module="companies" />;
  return <DuplicatesScreen key={subAccountId} kind={companyKind} subAccountId={subAccountId} />;
}

interface Pair {
  id: string;
  ids: [string, string];
  reasons: { field: string; value: string }[];
  score: number;
}

interface Group {
  field: string;
  value: string;
  ids: string[];
  pairs: Pair[];
  served: boolean;
}

function groupOfRaw(raw: Record<string, unknown>): { field: string; value: string; ids: string[] } | null {
  const ids = raw['contactIds'];
  if (!Array.isArray(ids) || ids.length < 2 || typeof raw['field'] !== 'string') return null;
  return { field: raw['field'], value: typeof raw['value'] === 'string' ? raw['value'] : '', ids: ids.map(String) };
}

function pairOf(raw: Record<string, unknown>): Pair | null {
  const ids = raw['contactIds'] ?? raw['companyIds'];
  const reasons = raw['shared'] ?? raw['reasons'];
  if (!Array.isArray(ids) || ids.length !== 2 || typeof raw['id'] !== 'string') return null;
  return { id: raw['id'], ids: [String(ids[0]), String(ids[1])], reasons: Array.isArray(reasons) ? (reasons as Pair['reasons']) : [], score: Number(raw['score'] ?? 0) };
}

const FOLD_AT = 3;

const REASONS: ReadonlyMap<string, MessageKey> = new Map([
  ['name', 'crm.duplicates.reason.name'],
  ['email', 'crm.duplicates.reason.email'],
  ['phone', 'crm.duplicates.reason.phone'],
  ['email-domain', 'crm.duplicates.reason.email-domain'],
  ['handle', 'crm.duplicates.reason.handle'],
  ['order-phone', 'crm.duplicates.reason.order-phone'],
]);
const reasonLabel = (field: string): MessageKey => REASONS.get(field) ?? 'crm.duplicates.reason.other';

function groupOf(pair: Pair): { field: string; value: string } {
  const first = pair.reasons[0];
  return first ? { field: first.field, value: first.value } : { field: 'name', value: '' };
}

export function DuplicatesScreen({ kind, subAccountId }: { kind: RecordKindConfig; subAccountId: string }) {
  const { t, format } = useApp();
  const api = useApi();
  const change = useNamedChange();
  const tools = kind.tools.duplicates;
  const { may, probe } = useMay(tools ? [tools.preview, tools.apply, tools.dismiss, ...(tools.many ? [tools.many] : [])] : [], { failedIsNone: true });
  const canMerge = tools && mayShow(may, tools.preview) && mayShow(may, tools.apply);
  const canMergeMany = Boolean(canMerge && tools?.many && mayShow(may, tools.many));
  const list = useNamedToolQuery<{ pairs: Record<string, unknown>[]; groups?: Record<string, unknown>[] }>(tools?.list ?? '', tools ? {} : null);
  const [merging, setMerging] = useState<[string, string] | null>(null);
  const [mergingMany, setMergingMany] = useState<string[] | null>(null);
  const pairs = useMemo(() => (list.data?.pairs ?? []).map(pairOf).filter((p): p is Pair => p !== null), [list.data]);
  const served = useMemo(() => (list.data?.groups ?? []).map(groupOfRaw).filter((g): g is NonNullable<ReturnType<typeof groupOfRaw>> => g !== null), [list.data]);
  const many = kindWord(t, kind, 'many');
  const [by, setBy] = useState<string>('all');
  const [opened, setOpened] = useState<ReadonlySet<string>>(new Set());
  const toggleGroup = (key: string) =>
    setOpened((now) => {
      const next = new Set(now);
      if (next.has(key)) next.delete(key);
      else next.add(key);
      return next;
    });
  const fieldsFound = [...new Set([...served.map((g) => g.field), ...pairs.map((p) => groupOf(p).field)])];
  const groups = useMemo(() => {
    const out = new Map<string, Group>();
    for (const g of served) out.set(`${g.field}:${g.value}`, { ...g, ids: [...g.ids], pairs: [], served: true });
    for (const pair of pairs) {
      const inServed = pair.reasons.find((r) => out.has(`${r.field}:${r.value}`));
      const g = inServed ?? groupOf(pair);
      const key = `${g.field}:${g.value}`;
      const group = out.get(key) ?? { field: g.field, value: g.value, ids: [], pairs: [], served: false };
      group.pairs.push(pair);
      for (const id of pair.ids) if (!group.ids.includes(id)) group.ids.push(id);
      out.set(key, group);
    }
    return [...out.values()].filter((g) => by === 'all' || g.field === by).sort((a, b) => b.ids.length - a.ids.length);
  }, [served, pairs, by]);
  const pairFor = (group: Group): Pair | null => group.pairs.find((p) => group.ids.length === 2 && p.ids.includes(group.ids[0] ?? '') && p.ids.includes(group.ids[1] ?? '')) ?? null;
  const reasonText = (field: string, value: string) => (field === 'name' ? t('crm.duplicates.reason.name') : `${t(reasonLabel(field))}: ${value}`);

  return (
    <div className="flex min-h-full flex-col" data-testid="duplicates">
      {probe}
      <PageHeader
        title={t('crm.duplicates.title', { records: many })}
        description={list.data ? t('crm.duplicates.count', { count: format.number(groups.length) }) : null}
        actions={
          <Button variant="secondary" asChild>
            <Link to="/s/$subAccountId/$module" params={{ subAccountId, module: kind.module }}>
              {t('records.page.backTo', { records: many })}
            </Link>
          </Button>
        }
      />
      <div className="flex flex-col gap-3 px-4 pb-6 md:px-6">
        {list.error ? (
          <Notice
            tone="danger"
            title={t('crm.duplicates.error')}
            description={list.error.message}
            action={
              <Button size="sm" onClick={() => void list.refresh()}>
                {t('records.retry')}
              </Button>
            }
          />
        ) : null}
        {fieldsFound.length > 1 ? (
          <div className="flex flex-wrap items-center gap-2" role="group" aria-label={t('crm.duplicates.findBy')} data-testid="duplicates-find-by">
            <span className="text-small text-text-muted">{t('crm.duplicates.findBy')}</span>
            {['all', ...fieldsFound].map((field) => (
              <Button key={field} size="sm" variant={by === field ? 'primary' : 'secondary'} aria-pressed={by === field} onClick={() => setBy(field)}>
                {field === 'all' ? t('crm.duplicates.findAll') : t(reasonLabel(field))}
              </Button>
            ))}
          </div>
        ) : null}
        <div className="overflow-x-auto">
          <Table aria-label={t('crm.duplicates.title', { records: many })}>
            <TableHeader>
              <tr>
                <TableHead>{kindWord(t, kind, 'one')}</TableHead>
                <TableHead>{kindWord(t, kind, 'one')}</TableHead>
                <TableHead>{t('crm.duplicates.shared')}</TableHead>
                <TableHead>
                  <span className="sr-only">{t('settings.actions')}</span>
                </TableHead>
              </tr>
            </TableHeader>
            <TableBody>
              {list.loading
                ? Array.from({ length: 3 }, (_, i) => (
                    <TableRow key={i}>
                      {Array.from({ length: 4 }, (__, j) => (
                        <TableCell key={j}>
                          <Skeleton className="w-24" />
                        </TableCell>
                      ))}
                    </TableRow>
                  ))
                : groups.map((group) => {
                    const key = `${group.field}:${group.value}`;
                    const pair = pairFor(group) ?? (group.served && group.ids.length === 2 ? { id: '', ids: [group.ids[0] ?? '', group.ids[1] ?? ''] as [string, string], reasons: [{ field: group.field, value: group.value }], score: 0 } : null);
                    const members = pair === null && group.served && group.pairs.length === 0;
                    const mergeAll = group.served && group.ids.length > 2 && canMergeMany;
                    const rows = members ? group.ids.length : pair ? 1 : group.pairs.length;
                    const open = rows <= FOLD_AT || opened.has(key);
                    const fold = rows > FOLD_AT;
                    return (
                      <Fragment key={key}>
                        <TableRow data-testid="duplicate-group">
                          <TableCell colSpan={4} className="bg-surface-subtle">
                            <span className="flex flex-wrap items-center gap-2">
                              {fold ? (
                                <Button variant="ghost" size="icon-sm" aria-expanded={open} aria-label={open ? t('crm.duplicates.fold', { records: many }) : t('crm.duplicates.unfold', { records: many })} onClick={() => toggleGroup(key)} data-testid="duplicate-group-toggle">
                                  <Icon icon={open ? ChevronDown : ChevronRight} size="sm" className="rtl:-scale-x-100" />
                                </Button>
                              ) : null}
                              <span className="text-body-medium text-text">{reasonText(group.field, group.value)}</span>
                              {open ? null : (
                                <Badge tone="accent" data-testid="duplicate-group-count">
                                  {t('crm.duplicates.groupCount', { count: format.number(group.ids.length), records: many })}
                                </Badge>
                              )}
                              {mergeAll ? (
                                <span className="w-full sm:ms-auto sm:w-auto">
                                  <Button size="sm" variant="secondary" onClick={() => setMergingMany(group.ids)} data-testid="group-merge">
                                    <Icon icon={GitMerge} size="sm" />
                                    {t('crm.duplicates.mergeAll', { count: format.number(group.ids.length) })}
                                  </Button>
                                </span>
                              ) : null}
                            </span>
                          </TableCell>
                        </TableRow>
                        {open && members
                          ? group.ids.map((id) => (
                              <TableRow key={id} data-testid="duplicate-member">
                                <TableCell colSpan={4}>
                                  <RecordName kind={kind} id={id} subAccountId={subAccountId} />
                                </TableCell>
                              </TableRow>
                            ))
                          : null}
                        {(open && !members ? (pair ? [pair] : group.pairs) : []).map((shownPair) => (
                          <TableRow key={shownPair.id || shownPair.ids.join(':')} data-testid="duplicate-pair">
                            {shownPair.ids.map((id) => (
                              <TableCell key={id}>
                                <RecordName kind={kind} id={id} subAccountId={subAccountId} />
                              </TableCell>
                            ))}
                            <TableCell className="text-text-secondary">
                              <span className="flex flex-wrap gap-1">
                                {shownPair.reasons.length === 0 ? <Badge>{t('crm.duplicates.reason.name')}</Badge> : null}
                                {shownPair.reasons.map((r) => (
                                  <Badge key={`${r.field}-${r.value}`}>{reasonText(r.field, r.value)}</Badge>
                                ))}
                              </span>
                            </TableCell>
                            <TableCell>
                              <span className="flex justify-end gap-1">
                                {canMerge ? (
                                  <Button size="sm" variant="secondary" onClick={() => setMerging(shownPair.ids)} data-testid="pair-merge">
                                    <Icon icon={GitMerge} size="sm" />
                                    {t('crm.merge.button')}
                                  </Button>
                                ) : null}
                                {tools && shownPair.id && mayShow(may, tools.dismiss) ? (
                                  <Button
                                    size="sm"
                                    variant="ghost"
                                    onClick={() => {
                                      void change({ tool: tools.dismiss, input: { id: shownPair.id }, done: t('crm.duplicates.dismissed'), after: () => api.cache.invalidate(tools.list) });
                                    }}
                                  >
                                    {t('crm.duplicates.dismiss')}
                                  </Button>
                                ) : null}
                              </span>
                            </TableCell>
                          </TableRow>
                        ))}
                      </Fragment>
                    );
                  })}
            </TableBody>
          </Table>
          {!list.loading && !list.error && groups.length === 0 ? <EmptyState icon={CopyCheck} title={t('crm.duplicates.none', { records: many })} /> : null}
        </div>
      </div>
      <MergeDialog
        kind={kind}
        subAccountId={subAccountId}
        ids={canMerge ? merging : null}
        onClose={(merged) => {
          setMerging(null);
          if (merged) api.cache.invalidate(tools?.list ?? '');
        }}
      />
      <MergeManyDialog
        kind={kind}
        subAccountId={subAccountId}
        ids={canMergeMany ? mergingMany : null}
        onClose={(merged) => {
          setMergingMany(null);
          if (merged) api.cache.invalidate(tools?.list ?? '');
        }}
      />
    </div>
  );
}

function RecordName({ kind, id, subAccountId }: { kind: RecordKindConfig; id: string; subAccountId: string }) {
  const { t } = useApp();
  const record = useNamedToolQuery<RecordRow>(kind.tools.get, { id });
  if (record.loading) return <Skeleton className="w-24" />;
  if (!record.data) return <span className="text-text-muted">{t('shared.person.someone')}</span>;
  const email = record.data['email'];
  return (
    <span className="flex min-w-0 flex-col">
      <Link to={kind.route} params={{ subAccountId, recordId: id }} className="truncate text-body-medium text-text hover:underline">
        {kind.name(record.data) || t('records.unnamed')}
      </Link>
      {typeof email === 'string' ? <span className="truncate text-small text-text-muted">{email}</span> : null}
    </span>
  );
}
