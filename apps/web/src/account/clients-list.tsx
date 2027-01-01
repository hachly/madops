// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import {
  Avatar,
  Badge,
  Button,
  Checkbox,
  cn,
  Dialog,
  DialogContent,
  EmptyState,
  FieldRow,
  Icon,
  Input,
  Menu,
  MenuContent,
  MenuItem,
  MenuLabel,
  MenuSeparator,
  MenuTrigger,
  Mono,
  Notice,
  PageHeader,
  Popover,
  PopoverContent,
  PopoverTrigger,
  Select,
  SelectContent,
  SelectItem,
  SelectTrigger,
  SelectValue,
  Skeleton,
  Table,
  TableBody,
  TableCell,
  TableHead,
  TableHeader,
  TableRow,
  Tag,
} from '@mados/ui';
import { useNavigate, useSearch } from '@tanstack/react-router';
import { ArrowLeftRight, Building2, CalendarClock, Camera, Check, ChevronLeft, ChevronRight, Columns3, Copy, Download, ExternalLink, MoreVertical, Pause, Play, Plus, Search, SearchX, Settings2, Store, Tags, Trash2, Undo2, X } from 'lucide-react';
import { useEffect, useMemo, useRef, useState, type FormEvent, type ReactNode } from 'react';
import { useApi, useToolQuery } from '../api/api-context.tsx';
import { useBoot } from '../api/boot.ts';
import type { ToolInput, ToolOutput } from '../api/tools.generated.ts';
import type { ToolCallError } from '../api/tools.ts';
import { useApp } from '../app-context.tsx';
import { displayPhone, examplePhone } from '@mados/shared/phone';
import { deviceRegion, deviceTimeZone } from '../i18n/format.ts';
import type { MessageKey } from '../i18n/translator.ts';
import { CountryPicker } from '../shared/country-picker.tsx';
import { saveBlob } from '../money/common.tsx';
import { ListCard, Segments, type Segment } from '../money/payments/list-parts.tsx';
import { SortButton } from '../records/list/sort-button.tsx';
import type { Sort } from '../records/types.ts';
import { useSettingsChange } from '../settings/access.tsx';
import { mayShow, useMay } from '../shared/may.tsx';
import { usePhone } from '../shared/use-phone.ts';
import { useToast } from '../shell/toasts.tsx';
import { NeedsAttention, useOpenClient } from './agency-pages.tsx';
import { CHOOSE_PLAN_HREF, PlanRoomHint } from './billing-settings.tsx';
import { ownBusinessOnly } from './billing-types.ts';
import { usePauseClient } from './pause-client.tsx';
import { CurrencyPicker } from './currency-picker.tsx';
import { countryCurrency } from './device-place.ts';
import { BulkChangeDialog } from './clients-bulk.tsx';
import { ZonePicker } from '../shared/zone-picker.tsx';
import { AppLink, errorOf, FormDialog, Loaded, PlanStart } from './parts.tsx';
import { useHolds } from './snapshot-items.tsx';
import { CLIENT_BILLING_STATES, CLIENT_PAGE_SIZES, CLIENT_SORTS, type ClientsSearch } from './search.ts';

type Row = ToolOutput<'clients.list'>['clients'][number];
type BillingState = NonNullable<Row['billing']>['state'];
type SortKey = NonNullable<ToolInput<'clients.list'>['sort']>;
const PAGE_SIZES = CLIENT_PAGE_SIZES;

const COLUMNS = ['billing', 'plan', 'attention', 'phone', 'email', 'tags', 'created', 'signin'] as const;
type Column = (typeof COLUMNS)[number];
const DEFAULT_COLUMNS: readonly Column[] = COLUMNS.filter((c) => c !== 'phone' && c !== 'email');
const COLUMN_LABEL: Record<Column, MessageKey> = {
  phone: 'agency.clients.column.phone',
  email: 'agency.clients.column.email',
  billing: 'agency.clients.billingColumn',
  plan: 'agency.clients.plan',
  attention: 'shell.needsAttention.label',
  tags: 'agency.clients.tags',
  created: 'agency.clients.createdColumn',
  signin: 'agency.clients.signInColumn',
};
const COLUMN_SORT: Partial<Record<Column, SortKey>> = { attention: 'needsAttention', billing: 'billingState', created: 'createdAt', signin: 'lastStaffSignInAt' };
const SORT_LABEL: Record<SortKey, MessageKey> = {
  needsAttention: 'shell.needsAttention.label',
  name: 'agency.clients.name',
  createdAt: 'agency.clients.createdColumn',
  lastStaffSignInAt: 'agency.clients.signInColumn',
  billingState: 'agency.clients.billingColumn',
  nextChargeAt: 'agency.clients.nextChargeColumn',
};
const BILLING_STATES: readonly BillingState[] = CLIENT_BILLING_STATES;
const COLUMNS_KEY = 'madops.agency.clients.columns';
const LIST_ACTIONS = ['clients.create', 'clients.export', 'reports.schedules.list', 'snapshots.list', 'client-plans.list', 'clients.tags.add', 'clients.tags.remove', 'clients.bulk.start', 'rebilling.set', 'clients.pause', 'clients.restore'] as const;
type TagAction = 'add' | 'remove';
type MayRun = { pause: boolean; restore: boolean };

const BILLING_TONE = { 'past-due': 'danger', 'awaiting-payment': 'warning', paused: 'warning', cancelling: 'warning', trialing: 'neutral', active: 'success', none: 'neutral' } as const;

function savedColumns(): Column[] {
  try {
    const saved: unknown = JSON.parse(window.localStorage.getItem(COLUMNS_KEY) ?? 'null');
    if (Array.isArray(saved)) return COLUMNS.filter((c) => saved.includes(c));
  } catch {
  }
  return [...DEFAULT_COLUMNS];
}

function saveColumns(columns: readonly Column[]) {
  try {
    window.localStorage.setItem(COLUMNS_KEY, JSON.stringify(columns));
  } catch {
  }
}

function without(search: ClientsSearch, key: keyof ClientsSearch): ClientsSearch {
  const next = { ...search };
  delete next[key];
  return next;
}

export function ClientsListPage() {
  const { t, format } = useApp();
  const navigate = useNavigate();
  const toast = useToast();
  const { openClient } = useOpenClient();
  const search: ClientsSearch = useSearch({ strict: false });
  const [q, setQ] = useState(search.q ?? '');
  useEffect(() => setQ(search.q ?? ''), [search.q]);
  const plans = useToolQuery('client-plans.list', {});
  const billing: BillingState | null = search.billing ?? null;
  const sort: Sort[] = useMemo(() => [search.sort ? { field: search.sort, direction: search.dir ?? 'asc' } : { field: 'needsAttention', direction: 'desc' }], [search.sort, search.dir]);
  const [columns, setColumns] = useState<Column[]>(savedColumns);
  const pageSize = search.size ?? PAGE_SIZES[0];
  const turned = search.pages ?? [];
  const [selected, setSelected] = useState<ReadonlySet<string>>(new Set());
  const [tagging, setTagging] = useState<{ action: TagAction; clients: readonly Row[] } | null>(null);
  const { may, probe } = useMay(LIST_ACTIONS);
  const mayCreate = may?.has('clients.create') === true;
  const mayRun = { pause: may !== undefined && mayShow(may, 'clients.pause'), restore: may !== undefined && mayShow(may, 'clients.restore') };
  const mayTag: Record<TagAction, boolean> = { add: may !== undefined && mayShow(may, 'clients.tags.add'), remove: may !== undefined && mayShow(may, 'clients.tags.remove') };
  const mayBulk = may !== undefined && mayShow(may, 'clients.bulk.start');
  const mayRebill = may !== undefined && mayShow(may, 'rebilling.set');
  const [changing, setChanging] = useState<readonly Row[] | null>(null);

  const filters = {
    ...(search.q ? { q: search.q } : {}),
    ...(search.plan ? { clientPlanId: search.plan } : {}),
    ...(search.tag ? { tag: search.tag } : {}),
    ...(search.show === 'paused' ? { paused: true } : search.show === 'trash' ? {} : { paused: false }),
    ...(search.show === 'trash' ? { trash: true } : {}),
    ...(billing ? { billingState: [billing] } : {}),
  };
  const sorted = sort[0] ? { sort: sort[0].field as SortKey, direction: sort[0].direction } : {};
  const page = turned.length;
  const cursor = turned[page - 1];
  const list = useToolQuery('clients.list', { ...filters, ...sorted, ...(cursor ? { cursor } : {}), limit: pageSize });
  const view = JSON.stringify([filters, sorted, pageSize, cursor]);
  useEffect(() => setSelected(new Set()), [view]);

  const go = (next: ClientsSearch, keepPage = false) => void navigate({ to: '/agency/sub-accounts', search: keepPage ? next : without(next, 'pages') });
  useEffect(() => {
    if (q.trim() === (search.q ?? '')) return;
    const timer = setTimeout(() => {
      const rest = without(search, 'q');
      go(q.trim() ? { ...rest, q: q.trim() } : rest);
    }, 300);
    return () => clearTimeout(timer);
  }, [q]);
  const turn = (pages: string[]) => void navigate({ to: '/agency/sub-accounts', search: pages.length ? { ...search, pages } : without(search, 'pages') });
  const setSort = (next: Sort[]) => {
    const rest = without(without(search, 'sort'), 'dir');
    const key = CLIENT_SORTS.find((k) => k === next[0]?.field);
    go(key && next[0] ? { ...rest, sort: key, dir: next[0].direction } : rest);
  };
  const setBilling = (next: BillingState | null) => go(next ? { ...search, billing: next } : without(search, 'billing'));
  const setPageSize = (next: number) => {
    const size = PAGE_SIZES.find((n) => n === next);
    go(size && size !== PAGE_SIZES[0] ? { ...search, size } : without(search, 'size'));
  };
  const planName = (id: string | null) => (id ? (plans.data?.plans.find((p) => p.id === id)?.name ?? '') : '');
  const filtered = Boolean(search.q || search.plan || search.tag || search.show || billing);
  const phone = usePhone();
  const rows = list.data?.clients ?? [];
  const count = list.data?.count ?? 0;
  const pages = Math.max(1, Math.ceil(count / pageSize));
  const chosen = rows.filter((c) => selected.has(c.id));
  const taggable = chosen.filter((c) => c.deletedAt === null);
  const knownTags = useMemo(() => [...new Set(rows.flatMap((c) => c.tags))].sort((a, b) => a.localeCompare(b)), [rows]);
  const toggle = (id: string) => setSelected((now) => (now.has(id) ? new Set([...now].filter((x) => x !== id)) : new Set([...now, id])));
  const shows = (column: Column) => columns.includes(column);
  const sortOf = (key: SortKey) => (sort[0]?.field === key ? sort[0].direction : 'none');
  const toggleSort = (key: SortKey) => {
    const now = sortOf(key);
    setSort(now === 'none' || !search.sort ? [{ field: key, direction: 'asc' }] : now === 'asc' ? [{ field: key, direction: 'desc' }] : []);
  };
  const clearFilters = () => go({});
  const api = useApi();
  const [exporting, setExporting] = useState(false);
  const exportCsv = async () => {
    setExporting(true);
    try {
      const { data } = await api.change('clients.export', { ...filters, ...sorted });
      saveBlob(new Blob([data.csv], { type: 'text/csv' }), data.fileName);
      toast({ message: t('agency.clients.exported', { count: format.number(data.count) }) });
    } catch (caught) {
      toast({ message: errorOf(caught).message, tone: 'danger' });
    } finally {
      setExporting(false);
    }
  };

  return (
    <div className="flex flex-col" data-testid="agency-clients">
      <PageHeader
        title={t('agency.nav.clients')}
        actions={
          <>
            {mayCreate && (
              <Button variant="primary" onClick={() => go({ ...search, create: true }, true)} data-testid="create-client-open">
                <Icon icon={Plus} size="sm" />
                {t('agency.clients.create')}
              </Button>
            )}
            <Menu>
              <MenuTrigger asChild>
                <Button variant="secondary" size="icon" aria-label={t('agency.clients.pageMenu')} data-testid="clients-page-menu">
                  <Icon icon={MoreVertical} size="sm" />
                </Button>
              </MenuTrigger>
              <MenuContent align="end">
                <MenuItem onSelect={() => go({ show: 'paused' })}>
                  <Icon icon={Pause} size="sm" />
                  {t('agency.clients.showPausedOnes')}
                </MenuItem>
                <MenuItem onSelect={() => go({ show: 'trash' })}>
                  <Icon icon={Trash2} size="sm" />
                  {t('agency.clients.openTrash')}
                </MenuItem>
                {may?.has('clients.export') ? (
                  <MenuItem disabled={exporting} onSelect={() => void exportCsv()} data-testid="clients-export">
                    <Icon icon={Download} size="sm" />
                    {t('agency.clients.export')}
                  </MenuItem>
                ) : null}
                {may?.has('reports.schedules.list') ? (
                  <MenuItem onSelect={() => void navigate({ href: '/agency/sub-accounts/scheduled-reports' })} data-testid="clients-scheduled-reports">
                    <Icon icon={CalendarClock} size="sm" />
                    {t('agency.scheduledReports.open')}
                  </MenuItem>
                ) : null}
                {may?.has('snapshots.list') || may?.has('client-plans.list') ? <MenuSeparator /> : null}
                {may?.has('snapshots.list') ? (
                  <MenuItem onSelect={() => void navigate({ href: '/agency/snapshots' })}>
                    <Icon icon={Camera} size="sm" />
                    {t('agency.nav.snapshots')}
                  </MenuItem>
                ) : null}
                {may?.has('client-plans.list') ? (
                  <MenuItem onSelect={() => void navigate({ href: '/agency/plans' })}>
                    <Icon icon={Store} size="sm" />
                    {t('agency.nav.plans')}
                  </MenuItem>
                ) : null}
              </MenuContent>
            </Menu>
          </>
        }
      />
      <div className="flex flex-col gap-3 px-4 pb-8 md:px-6">
        <ListCard
          label={chosen.length > 0 ? t('agency.clients.bulk') : t('agency.clients.toolbar')}
          toolbar={
            chosen.length > 0 ? (
              <div className="flex min-h-control min-w-0 flex-1 flex-wrap items-center gap-1" data-testid="clients-bulk">
                <span className="me-2 inline-flex h-control items-center gap-2 rounded-full bg-accent-soft ps-3 pe-1 text-small-medium text-text-accent">
                  <span className="tabular-nums">{t('agency.clients.selected', { count: chosen.length })}</span>
                  <Button variant="ghost" size="icon-sm" className="rounded-full text-text-accent hover:bg-surface hover:text-text-accent" aria-label={t('agency.clients.clearSelection')} onClick={() => setSelected(new Set())}>
                    <Icon icon={X} size="sm" />
                  </Button>
                </span>
                {mayTag.add && taggable.length > 0 ? (
                  <Button variant="ghost" size="sm" onClick={() => setTagging({ action: 'add', clients: taggable })} data-testid="clients-bulk-tag">
                    <Icon icon={Tags} size="sm" />
                    {t('agency.clients.addTags')}
                  </Button>
                ) : null}
                {mayTag.remove && taggable.some((c) => c.tags.length > 0) ? (
                  <Button variant="ghost" size="sm" onClick={() => setTagging({ action: 'remove', clients: taggable })} data-testid="clients-bulk-untag">
                    <Icon icon={Tags} size="sm" />
                    {t('agency.clients.removeTags')}
                  </Button>
                ) : null}
                {mayBulk && taggable.length > 0 ? (
                  <Button variant="ghost" size="sm" onClick={() => setChanging(taggable)} data-testid="clients-bulk-change-open">
                    <Icon icon={Settings2} size="sm" />
                    {t('agency.clients.bulkChange.open')}
                  </Button>
                ) : null}
              </div>
            ) : (
              <>
                <div className="flex min-w-0 flex-1 flex-wrap items-center gap-2">
                  <div className="min-w-0 flex-1 sm:w-36 sm:flex-none">
                    <Select
                      value={search.show ?? 'active'}
                      onValueChange={(v) => {
                        const rest = without(search, 'show');
                        go(v === 'active' ? rest : { ...rest, show: v as 'paused' | 'trash' });
                      }}
                    >
                      <SelectTrigger aria-label={t('agency.clients.show')} data-testid="clients-show">
                        <SelectValue />
                      </SelectTrigger>
                      <SelectContent>
                        <SelectItem value="active">{t('agency.clients.showAll')}</SelectItem>
                        <SelectItem value="paused">{t('agency.clients.showPaused')}</SelectItem>
                        <SelectItem value="trash">{t('agency.clients.showTrash')}</SelectItem>
                      </SelectContent>
                    </Select>
                  </div>
                  {(plans.data?.plans.length ?? 0) > 0 ? (
                    <div className="min-w-0 flex-1 sm:w-44 sm:flex-none">
                      <Select
                        value={search.plan ?? 'any'}
                        onValueChange={(v) => {
                          const rest = without(search, 'plan');
                          go(v === 'any' ? rest : { ...rest, plan: v });
                        }}
                      >
                        <SelectTrigger aria-label={t('agency.clients.plan')} data-testid="clients-plan">
                          <SelectValue />
                        </SelectTrigger>
                        <SelectContent>
                          <SelectItem value="any">{t('agency.clients.anyPlan')}</SelectItem>
                          {(plans.data?.plans ?? []).map((p) => (
                            <SelectItem key={p.id} value={p.id}>
                              {p.name}
                            </SelectItem>
                          ))}
                        </SelectContent>
                      </Select>
                    </div>
                  ) : null}
                  <div className="min-w-0 flex-1 sm:w-44 sm:flex-none">
                    <Select value={billing ?? 'any'} onValueChange={(v) => setBilling(v === 'any' ? null : (v as BillingState))}>
                      <SelectTrigger aria-label={t('agency.clients.billingColumn')} data-testid="clients-billing">
                        <SelectValue />
                      </SelectTrigger>
                      <SelectContent>
                        <SelectItem value="any">{t('agency.clients.anyBilling')}</SelectItem>
                        {BILLING_STATES.map((s) => (
                          <SelectItem key={s} value={s}>
                            {t(`agency.clients.billing.${s}`)}
                          </SelectItem>
                        ))}
                      </SelectContent>
                    </Select>
                  </div>
                  <SortButton options={(Object.keys(SORT_LABEL) as SortKey[]).map((key) => ({ key, label: t(SORT_LABEL[key]) }))} sort={search.sort ? sort : []} onChange={setSort} />
                  {search.tag ? (
                    <Tag removeLabel={t('agency.clients.clearTag')} onRemove={() => go(without(search, 'tag'))}>
                      {search.tag}
                    </Tag>
                  ) : null}
                </div>
                <div className="flex w-full items-center gap-2 md:w-auto">
                  <ColumnsMenu shown={columns} onChange={(next) => { setColumns(next); saveColumns(next); }} />
                  <form
                    className="relative min-w-0 flex-1 md:w-60 md:flex-none"
                    role="search"
                    onSubmit={(e) => {
                      e.preventDefault();
                      const rest = without(search, 'q');
                      go(q.trim() ? { ...rest, q: q.trim() } : rest);
                    }}
                  >
                    <Icon icon={Search} size="sm" className="pointer-events-none absolute start-2.5 top-1/2 -translate-y-1/2 text-text-muted" />
                    <Input type="search" className="ps-8" aria-label={t('agency.clients.search')} placeholder={t('agency.clients.search')} value={q} onChange={(e) => setQ(e.target.value)} data-testid="clients-search" />
                  </form>
                </div>
              </>
            )
          }
        >
          <div className="border-t border-border">
            {list.error && !list.data ? (
              <div className="p-3">
                <Loaded query={list}>{() => null}</Loaded>
              </div>
            ) : list.data && rows.length === 0 ? (
              <EmptyState
                icon={filtered ? SearchX : Building2}
                title={filtered ? t('agency.clients.noMatch') : t('agency.clients.empty')}
                action={
                  filtered ? (
                    <Button onClick={clearFilters}>{t('agency.clients.clearFilters')}</Button>
                  ) : mayCreate ? (
                    <Button variant="primary" onClick={() => go({ create: true })}>
                      {t('agency.clients.create')}
                    </Button>
                  ) : null
                }
              />
            ) : phone ? (
              list.data ? (
                <ClientCards clients={rows} planName={planName} onTag={(tag) => go({ ...search, tag })} onSwitch={openClient} />
              ) : (
                <div className="flex flex-col gap-3 p-3" aria-busy="true">
                  <Skeleton className="w-2/3" />
                  <Skeleton className="w-1/2" />
                </div>
              )
            ) : (
              <div className="overflow-x-auto">
                <Table data-testid="clients-table" aria-busy={list.loading || list.refreshing}>
                  <TableHeader>
                    <TableRow>
                      <TableHead className="w-10">
                        <Checkbox
                          checked={chosen.length === rows.length && rows.length > 0 ? true : chosen.length > 0 ? 'indeterminate' : false}
                          onCheckedChange={(on) => setSelected(on === true ? new Set(rows.map((c) => c.id)) : new Set())}
                          aria-label={t('agency.clients.selectAll')}
                          data-testid="clients-select-all"
                        />
                      </TableHead>
                      <TableHead sort={sortOf('name')} onSort={() => toggleSort('name')}>
                        {t('agency.clients.name')}
                      </TableHead>
                      {COLUMNS.filter(shows).map((column) => {
                        const key = COLUMN_SORT[column];
                        return (
                          <TableHead key={column} {...(key ? { sort: sortOf(key), onSort: () => toggleSort(key) } : {})}>
                            {t(COLUMN_LABEL[column])}
                          </TableHead>
                        );
                      })}
                      <TableHead className="text-end">{t('agency.clients.actions')}</TableHead>
                    </TableRow>
                  </TableHeader>
                  <TableBody>
                    {list.data
                      ? rows.map((c) => (
                          <ClientTableRow
                            key={c.id}
                            client={c}
                            columns={columns}
                            chosen={selected.has(c.id)}
                            onToggle={() => toggle(c.id)}
                            planName={planName}
                            onTag={(tag) => go({ ...search, tag })}
                            onSwitch={openClient}
                            mayTag={mayTag}
                            mayRun={mayRun}
                            onTags={(action) => setTagging({ action, clients: [c] })}
                          />
                        ))
                      : Array.from({ length: 6 }, (_, i) => (
                          <TableRow key={i} data-testid="row-loading">
                            <TableCell className="w-10">
                              <Skeleton className="size-checkbox" />
                            </TableCell>
                            <TableCell>
                              <Skeleton className="w-32" />
                            </TableCell>
                            {COLUMNS.filter(shows).map((column) => (
                              <TableCell key={column}>
                                <Skeleton className="w-16" />
                              </TableCell>
                            ))}
                            <TableCell />
                          </TableRow>
                        ))}
                  </TableBody>
                </Table>
              </div>
            )}
          </div>
          <div className="flex min-h-11 shrink-0 flex-wrap items-center justify-between gap-x-3 gap-y-2 border-t border-border px-3 py-1.5">
            <p className="text-body text-text-secondary tabular-nums" data-testid="clients-range">
              {t('records.list.page', { page: format.number(page + 1), pages: format.number(pages) })}
            </p>
            <nav className="flex items-center gap-2" aria-label={t('records.list.pages')}>
              <Select value={String(pageSize)} onValueChange={(next) => setPageSize(Number(next))}>
                <SelectTrigger className="w-20" aria-label={t('records.list.pageSize')} data-testid="clients-page-size">
                  <SelectValue />
                </SelectTrigger>
                <SelectContent>
                  {PAGE_SIZES.map((size) => (
                    <SelectItem key={size} value={String(size)}>
                      {format.number(size)}
                    </SelectItem>
                  ))}
                </SelectContent>
              </Select>
              <Button variant="secondary" size="sm" aria-label={t('records.list.previous')} disabled={page === 0} onClick={() => turn(turned.slice(0, -1))} data-testid="clients-prev">
                <Icon icon={ChevronLeft} size="sm" strong className="rtl:-scale-x-100" />
                {t('records.list.prev')}
              </Button>
              <span className="inline-flex size-control items-center justify-center rounded-sm border border-accent bg-surface text-small-medium tabular-nums text-text-accent" aria-current="page">
                {format.number(page + 1)}
              </span>
              <Button variant="secondary" size="sm" aria-label={t('records.list.next')} disabled={!list.data?.cursor} onClick={() => (list.data?.cursor ? turn([...turned, list.data.cursor]) : undefined)} data-testid="clients-next">
                {t('records.list.nextShort')}
                <Icon icon={ChevronRight} size="sm" strong className="rtl:-scale-x-100" />
              </Button>
            </nav>
          </div>
        </ListCard>
      </div>
      {probe}
      <TagsDialog action={tagging?.action ?? null} clients={tagging?.clients ?? []} known={knownTags} onClose={() => setTagging(null)} onDone={() => setSelected(new Set())} />
      <BulkChangeDialog clients={changing} mayRebill={mayRebill} onClose={() => setChanging(null)} onDone={() => setSelected(new Set())} />
      <CreateClientDialog
        open={mayCreate && Boolean(search.create)}
        plans={plans.data?.plans ?? []}
        onClose={() => go(without(search, 'create'), true)}
        onCreated={(client, email) =>
          toast({
            message: client.invited ? t('agency.clients.createdInvited', { name: client.name, email }) : t('agency.clients.created', { name: client.name }),
            actionLabel: t('agency.clients.openIt'),
            onAction: () => openClient(client.id),
          })
        }
      />
    </div>
  );
}

function ClientTableRow({
  client: c,
  columns,
  chosen,
  onToggle,
  planName,
  onTag,
  onSwitch,
  mayTag,
  mayRun,
  onTags,
}: {
  client: Row;
  columns: readonly Column[];
  chosen: boolean;
  onToggle: () => void;
  planName: (id: string | null) => string;
  onTag: (tag: string) => void;
  onSwitch: (id: string) => void;
  mayTag: Record<TagAction, boolean>;
  mayRun: MayRun;
  onTags: (action: TagAction) => void;
}) {
  const { t, format } = useApp();
  const none = <span className="text-text-muted">—</span>;
  const cell: Record<Column, () => ReactNode> = {
    billing: () =>
      c.billing && c.billing.state !== 'none' ? (
        <span className="flex flex-col items-start">
          <Badge tone={BILLING_TONE[c.billing.state]}>{t(`agency.clients.billing.${c.billing.state}`)}</Badge>
          {c.billing.nextChargeAt && c.billing.nextCharge ? (
            <span className="text-small text-text-muted">{t('agency.clients.nextCharge', { amount: format.micros(c.billing.nextCharge.amountMicros, c.billing.nextCharge.currency), date: format.date(new Date(c.billing.nextChargeAt)) })}</span>
          ) : null}
        </span>
      ) : (
        none
      ),
    plan: () => planName(c.clientPlanId) || none,
    phone: () => (c.phone ? <Mono dir="ltr">{displayPhone(c.phone)}</Mono> : none),
    email: () => c.email ?? none,
    attention: () => <NeedsAttention client={c} />,
    tags: () =>
      c.tags.length ? (
        <div className="flex flex-wrap gap-1">
          {c.tags.map((tag) => (
            <button key={tag} type="button" onClick={() => onTag(tag)} className="rounded-sm" aria-label={t('agency.clients.filterTag', { tag })}>
              <Tag>{tag}</Tag>
            </button>
          ))}
        </div>
      ) : (
        none
      ),
    created: () => format.date(new Date(c.createdAt)),
    signin: () => (c.lastStaffSignInAt ? format.date(new Date(c.lastStaffSignInAt)) : t('agency.clients.neverSignedIn')),
  };
  const testId: Partial<Record<Column, string>> = { billing: `billing-${c.name}`, signin: `signin-${c.name}` };
  return (
    <TableRow selected={chosen} data-client={c.name}>
      <TableCell className="w-10">
        <Checkbox checked={chosen} onCheckedChange={onToggle} aria-label={t('agency.clients.selectOne', { name: c.name })} data-testid={`select-${c.name}`} />
      </TableCell>
      <TableCell className="text-body-medium">
        <span className="flex min-w-0 items-center gap-2">
          <Avatar name={c.name} size={22} />
          <AppLink href={`/agency/sub-accounts/${c.id}`} className="truncate text-text hover:text-text-accent hover:underline">
            {c.name}
          </AppLink>
          {c.operatingBusiness && <Badge>{t('agency.clients.ownBusiness')}</Badge>}
        </span>
      </TableCell>
      {COLUMNS.filter((column) => columns.includes(column)).map((column) => (
        <TableCell key={column} className={cn('text-text-secondary', (column === 'created' || column === 'signin') && 'tabular-nums')} data-testid={testId[column]}>
          {cell[column]()}
        </TableCell>
      ))}
      <TableCell className="text-end">
        <span className="inline-flex items-center gap-1">
          {c.deletedAt ? null : (
            <Button variant="ghost" size="icon-sm" className="text-text-accent hover:text-text-accent" aria-label={t('agency.clients.switchToName', { name: c.name })} title={t('agency.clients.switchTo')} onClick={() => onSwitch(c.id)} data-testid={`switch-to-${c.name}`}>
              <Icon icon={ArrowLeftRight} size="sm" />
            </Button>
          )}
          <RowMenu client={c} onSwitch={onSwitch} mayTag={mayTag} mayRun={mayRun} onTags={onTags} />
        </span>
      </TableCell>
    </TableRow>
  );
}

function RowMenu({ client: c, onSwitch, mayTag, mayRun, onTags }: { client: Row; onSwitch: (id: string) => void; mayTag: Record<TagAction, boolean>; mayRun: MayRun; onTags: (action: TagAction) => void }) {
  const { t } = useApp();
  const navigate = useNavigate();
  const { change } = useSettingsChange();
  const { pause, dialog } = usePauseClient();
  const refresh = ['clients.list', 'account.home.get', 'session.get'] as const;
  return (
    <>
      {dialog}
      <Menu>
        <MenuTrigger asChild>
          <Button variant="ghost" size="icon-sm" aria-label={t('agency.clients.rowMenu', { name: c.name })} data-testid={`client-menu-${c.name}`}>
            <Icon icon={MoreVertical} size="sm" />
          </Button>
        </MenuTrigger>
        <MenuContent align="end">
          <MenuLabel>{c.name}</MenuLabel>
          <MenuItem onSelect={() => void navigate({ href: `/agency/sub-accounts/${c.id}` })} data-testid={`client-manage-${c.name}`}>
            <Icon icon={Settings2} size="sm" />
            {t('agency.clients.manage')}
          </MenuItem>
          {c.deletedAt ? !mayRun.restore ? null : (
            <MenuItem onSelect={() => void change({ tool: 'clients.restore', input: { id: c.id }, done: () => t('agency.client.restored'), refresh, manage: false })}>
              <Icon icon={Undo2} size="sm" />
              {t('agency.client.restore')}
            </MenuItem>
          ) : (
            <>
              <MenuItem onSelect={() => onSwitch(c.id)}>
                <Icon icon={ArrowLeftRight} size="sm" />
                {t('agency.clients.switchTo')}
              </MenuItem>
              {mayTag.add ? (
                <MenuItem onSelect={() => onTags('add')} data-testid={`client-tag-${c.name}`}>
                  <Icon icon={Tags} size="sm" />
                  {t('agency.clients.addTags')}
                </MenuItem>
              ) : null}
              {mayTag.remove && c.tags.length > 0 ? (
                <MenuItem onSelect={() => onTags('remove')} data-testid={`client-untag-${c.name}`}>
                  <Icon icon={Tags} size="sm" />
                  {t('agency.clients.removeTags')}
                </MenuItem>
              ) : null}
              {c.operatingBusiness || !mayRun.pause ? null : c.pausedAt ? (
                <MenuItem onSelect={() => void change({ tool: 'clients.resume', input: { id: c.id }, done: () => t('agency.client.resumed'), refresh, manage: false })}>
                  <Icon icon={Play} size="sm" />
                  {t('agency.client.resume')}
                </MenuItem>
              ) : (
                <MenuItem onSelect={() => pause(c)}>
                  <Icon icon={Pause} size="sm" />
                  {t('agency.client.pause')}
                </MenuItem>
              )}
            </>
          )}
        </MenuContent>
      </Menu>
    </>
  );
}

function ColumnsMenu({ shown, onChange }: { shown: readonly Column[]; onChange: (next: Column[]) => void }) {
  const { t } = useApp();
  return (
    <Popover>
      <PopoverTrigger asChild>
        <Button variant="ghost" className="text-small-medium" data-testid="clients-columns">
          <Icon icon={Columns3} size="sm" />
          {t('agency.clients.columns')}
        </Button>
      </PopoverTrigger>
      <PopoverContent align="end" className="flex w-60 flex-col gap-1" aria-label={t('agency.clients.columns')}>
        {COLUMNS.map((column) => (
          <label key={column} className="flex cursor-pointer items-center gap-2 rounded-sm px-1 py-1 text-body text-text hover:bg-hover">
            <Checkbox
              checked={shown.includes(column)}
              onCheckedChange={(on) => onChange(COLUMNS.filter((c) => (c === column ? on === true : shown.includes(c))))}
              data-testid={`clients-column-${column}`}
            />
            {t(COLUMN_LABEL[column])}
          </label>
        ))}
      </PopoverContent>
    </Popover>
  );
}

type Shelf = 'all' | 'starters' | 'own' | 'imported';
const SHELVES: readonly Shelf[] = ['all', 'starters', 'own', 'imported'];

const ADDRESS_PATHS = ['address.lines', 'address.city', 'address.postalCode', 'address.region', 'address.country'] as const;
type AddressPath = (typeof ADDRESS_PATHS)[number];

interface Start {
  value: string;
  name: string;
  kind: 'blank' | 'snapshot' | 'starter';
  shelf: Exclude<Shelf, 'all'> | null;
  about: string;
}

function CreateClientDialog({ open, plans, onClose, onCreated }: {
  open: boolean;
  plans: ToolOutput<'client-plans.list'>['plans'];
  onClose: () => void;
  onCreated: (client: ToolOutput<'clients.create'>, email: string) => void;
}) {
  const { t } = useApp();
  const api = useApi();
  const accountCurrency = useBoot().data?.session.currency ?? null;
  const billing = useToolQuery('billing.get', open ? {} : null);
  const needsClientPlan = ownBusinessOnly(billing.data);
  const chooseWorkspace = open && !billing.loading && !needsClientPlan;
  const brands = useToolQuery('brands.list', chooseWorkspace ? {} : null);
  const snapshots = useToolQuery('snapshots.list', chooseWorkspace ? {} : null);
  const starters = useToolQuery('snapshots.starters.list', chooseWorkspace ? {} : null);
  const [step, setStep] = useState<'start' | 'details'>('start');
  const [find, setFind] = useState('');
  const [shelf, setShelf] = useState<Shelf>('all');
  const [name, setName] = useState('');
  const [contactName, setContactName] = useState('');
  const [email, setEmail] = useState('');
  const [inviteOwner, setInviteOwner] = useState(false);
  const [phone, setPhone] = useState('');
  const [website, setWebsite] = useState('');
  const [line1, setLine1] = useState('');
  const [line2, setLine2] = useState('');
  const [city, setCity] = useState('');
  const [postal, setPostal] = useState('');
  const [region, setRegion] = useState('');
  const [country, setCountry] = useState('');
  const [currency, setCurrency] = useState<string | null>(null);
  const [missing, setMissing] = useState<Partial<Record<AddressPath, MessageKey>>>({});
  const [made, setMade] = useState<string | null>(null);
  const [copied, setCopied] = useState(false);
  const accountZone = useToolQuery('settings.get', chooseWorkspace ? { key: 'general.time-zone' } : null);
  const zoneSet = accountZone.data?.source === 'account' && typeof accountZone.data.value === 'string' && accountZone.data.value !== '' ? accountZone.data.value : null;
  const zoneKnown = accountZone.data !== undefined || accountZone.error !== null;
  const [picked, setPicked] = useState<string | null>(null);
  const [state, setState] = useState('');
  useEffect(() => {
    const timer = window.setTimeout(() => setState(region.trim()), 300);
    return () => window.clearTimeout(timer);
  }, [region]);
  const placed = useToolQuery('clients.time-zone.get', country ? { country, ...(state ? { region: state } : {}) } : null);
  const [placeZone, setPlaceZone] = useState<string | null>(null);
  useEffect(() => {
    if (placed.data) setPlaceZone(placed.data.timeZone);
  }, [placed.data]);
  const usualZone = zoneSet ?? deviceTimeZone();
  const zoneShown = picked ?? (country ? (placeZone ?? usualZone) : usualZone);
  const [brandId, setBrandId] = useState('default');
  const [planId, setPlanId] = useState('none');
  const [snapshotId, setSnapshotId] = useState('none');
  const [error, setError] = useState<ToolCallError | null>(null);
  const [busy, setBusy] = useState(false);
  const details = useRef<HTMLFormElement>(null);
  useEffect(() => details.current?.querySelector('[role="alert"]')?.scrollIntoView({ block: 'center' }), [error, missing]);
  const [seen, setSeen] = useState(open);
  if (open !== seen) {
    setSeen(open);
    if (open) {
      setStep('start');
      setFind('');
      setShelf('all');
      setError(null);
      setMissing({});
      setMade(null);
      setCopied(false);
      setPicked(null);
    }
  }
  const contents = useHolds();
  const plansHere = plans.filter((p) => (brandId === 'default' ? brands.data?.brands.find((b) => b.isDefault)?.id === p.brandId : p.brandId === brandId));
  const starts: Start[] = [
    { value: 'none', name: t('agency.clients.blank'), kind: 'blank', shelf: null, about: '' },
    ...(snapshots.data?.snapshots ?? [])
      .filter((s) => s.deletedAt === null)
      .map((s): Start => {
        const imported = s.source.kind === 'shared' || s.source.kind === 'purchased';
        return { value: `snapshot:${s.id}`, name: s.name, kind: 'snapshot', shelf: imported ? 'imported' : 'own', about: contents(s) };
      }),
    ...(starters.data?.starters ?? []).map((s): Start => ({ value: `starter:${s.id}`, name: s.name, kind: 'starter', shelf: 'starters', about: '' })),
  ];
  const words = find.trim().toLowerCase();
  const onShelf = (s: Start, on: Shelf) => on === 'all' || s.shelf === on;
  const shown = starts.filter((s) => (s.kind === 'blank' ? !words : onShelf(s, shelf) && (!words || `${s.name} ${s.about}`.toLowerCase().includes(words))));
  const shelves: Segment<Shelf>[] = SHELVES.map((id) => ({ id, label: t(`agency.clients.shelf.${id}`), count: starts.filter((s) => s.kind !== 'blank' && onShelf(s, id)).length }));
  const chosen = starts.find((s) => s.value === snapshotId) ?? starts[0];
  const startError = error?.fieldMessage('snapshotId') ?? error?.fieldMessage('starterId') ?? null;
  const fields = ['name', 'contactName', 'email', 'phone', 'website', ...ADDRESS_PATHS, 'country', 'currency', 'timeZone', 'brandId', 'clientPlanId', 'snapshotId', 'starterId'];
  const shownByField = error !== null && fields.some((f) => error.fieldMessage(f) !== null);
  const fieldError = (path: string) => error?.fieldMessage(path) ?? null;
  const addressError = (path: AddressPath) => {
    const own = missing[path];
    return own ? t(own) : fieldError(path);
  };
  const filled = (v: string) => v.trim() !== '';
  const currencyShown = currency ?? (country ? countryCurrency(country) : null);
  const hasAddress = [line1, line2, city, postal, region].some(filled);

  const submit = (e: FormEvent) => {
    e.preventDefault();
    if (busy || !name.trim()) return;
    const lacking: Partial<Record<AddressPath, MessageKey>> = hasAddress && !country ? { 'address.country': 'agency.contact.countryNeeded' } : {};
    setMissing(lacking);
    if (Object.keys(lacking).length > 0) return;
    setBusy(true);
    void (async () => {
      try {
        const { data } = await api.change('clients.create', {
          name: name.trim(),
          ...(picked || !country ? { timeZone: zoneShown } : {}),
          ...(currencyShown ? { currency: currencyShown } : {}),
          ...(brandId !== 'default' ? { brandId } : {}),
          ...(country ? { country } : {}),
          ...(filled(contactName) ? { contactName: contactName.trim() } : {}),
          ...(filled(email) ? { email: email.trim(), inviteAdmin: inviteOwner } : {}),
          ...(filled(phone) ? { phone: phone.trim() } : {}),
          ...(filled(website) ? { website: website.trim() } : {}),
          ...(hasAddress
            ? { address: { lines: [line1, line2].map((l) => l.trim()).filter(Boolean), city: city.trim(), postalCode: postal.trim() || null, region: region.trim() || null, country } }
            : {}),
          ...(planId !== 'none' ? { clientPlanId: planId } : {}),
          ...(snapshotId.startsWith('snapshot:') ? { snapshotId: snapshotId.slice('snapshot:'.length) } : {}),
          ...(snapshotId.startsWith('starter:') ? { starterId: snapshotId.slice('starter:'.length) } : {}),
        });
        api.cache.invalidate('clients.list', 'account.home.get', 'session.get');
        onCreated(data, email.trim());
        for (const clear of [setName, setContactName, setEmail, setPhone, setWebsite, setLine1, setLine2, setCity, setPostal, setRegion, setCountry]) clear('');
        setInviteOwner(false);
        setSnapshotId('none');
        setError(null);
        if (data.paymentRequestUrl) setMade(data.paymentRequestUrl);
        else onClose();
      } catch (caught) {
        setError(errorOf(caught));
      } finally {
        setBusy(false);
      }
    })();
  };

  return (
    <Dialog open={open && !billing.loading && (needsClientPlan || zoneKnown)} onOpenChange={(next) => (next ? null : onClose())}>
      <DialogContent
        title={t('agency.clients.create')}
        {...(needsClientPlan ? { description: t('agency.clients.ownBusinessPlan') } : {})}
        closeLabel={t('shell.close')}
        className={!needsClientPlan && step === 'start' ? 'sm:max-w-5xl' : undefined}
        data-testid="create-client"
      >
        {needsClientPlan ? (
          <Button asChild variant="primary" className="justify-self-start">
            <AppLink href={CHOOSE_PLAN_HREF} data-testid="plan-room-choose">{t('account.billing.room.upgrade')}</AppLink>
          </Button>
        ) : made ? (
          <div className="flex flex-col gap-4" data-testid="create-client-payment">
            <Notice tone="success" title={t('agency.contact.paymentNote')} />
            <FieldRow label={t('agency.contact.paymentLink')} htmlFor="client-payment-link">
              <div className="flex flex-wrap gap-2 sm:flex-nowrap">
                <Input id="client-payment-link" readOnly value={made} onFocus={(e) => e.target.select()} className="min-w-0 flex-1" data-testid="create-client-payment-link" />
                <span className="flex shrink-0 gap-2">
                  <Button
                    variant="secondary"
                    onClick={() =>
                      void navigator.clipboard.writeText(made).then(
                        () => setCopied(true),
                        () => undefined,
                      )
                    }
                    data-testid="create-client-payment-copy"
                  >
                    <Icon icon={copied ? Check : Copy} size="sm" />
                    {copied ? t('agency.contact.copied') : t('agency.contact.copy')}
                  </Button>
                  <Button variant="secondary" asChild>
                    <a href={made} target="_blank" rel="noreferrer noopener" data-testid="create-client-payment-open">
                      <Icon icon={ExternalLink} size="sm" />
                      {t('agency.contact.open')}
                    </a>
                  </Button>
                </span>
              </div>
            </FieldRow>
            <div className="flex justify-end pt-1">
              <Button variant="primary" onClick={onClose} data-testid="create-client-done">
                {t('agency.contact.done')}
              </Button>
            </div>
          </div>
        ) : (
          <>
            {step === 'start' ? (
              <div className="flex flex-col gap-3">
                <div className="flex flex-wrap items-center justify-between gap-2">
                  <Segments label={t('agency.clients.shelves')} segments={shelves} value={shelf} onChange={setShelf} testId="client-start-shelf" />
                  <div className="relative w-full sm:w-64">
                    <Icon icon={Search} size="sm" className="pointer-events-none absolute start-2.5 top-1/2 -translate-y-1/2 text-text-muted" />
                    <Input type="search" className="ps-8" aria-label={t('agency.clients.search')} placeholder={t('agency.clients.search')} value={find} onChange={(e) => setFind(e.target.value)} data-testid="client-start-search" />
                  </div>
                </div>
                {shown.length === 0 ? (
                  <EmptyState icon={SearchX} title={t('agency.clients.noStart')} />
                ) : (
                  <div role="list" aria-label={t('agency.clients.startFrom')} className="grid grid-cols-1 gap-3 sm:grid-cols-2 lg:grid-cols-4" data-testid="client-start-from">
                    {shown.map((s) => (
                      <button
                        key={s.value}
                        type="button"
                        role="listitem"
                        aria-current={snapshotId === s.value ? 'true' : undefined}
                        onClick={() => {
                          setSnapshotId(s.value);
                          setError(null);
                          setStep('details');
                        }}
                        data-testid={`start-${s.value}`}
                        className={cn(
                          'group flex min-w-0 flex-col items-start gap-3 rounded-lg border p-3 text-start transition-colors hover:border-accent-border hover:bg-hover focus-visible:border-accent',
                          snapshotId === s.value ? 'border-accent bg-selected' : 'border-border bg-surface',
                        )}
                      >
                        <span className="relative flex h-24 w-full items-center justify-center rounded-md bg-surface-subtle">
                          <span className="inline-flex size-12 items-center justify-center rounded-full bg-chip text-text-muted">
                            <Icon icon={s.kind === 'blank' ? Plus : s.kind === 'snapshot' ? Camera : Store} className="size-icon-lg" />
                          </span>
                          <span aria-hidden className="absolute inset-0 flex items-center justify-center rounded-md bg-surface/80 opacity-0 transition-opacity group-hover:opacity-100 group-focus-visible:opacity-100">
                            <span className="inline-flex h-control items-center gap-1.5 rounded-md bg-accent px-3 text-body-medium text-accent-text">
                              {t('agency.clients.chooseStart')}
                              <Icon icon={ChevronRight} size="sm" className="rtl:-scale-x-100" />
                            </span>
                          </span>
                        </span>
                        <span className="flex w-full min-w-0 flex-col gap-0.5 text-center">
                          <span className="truncate text-body-medium text-text">{s.name}</span>
                          {s.about ? <span className="line-clamp-2 text-small text-text-muted" data-testid="start-about">{s.about}</span> : null}
                        </span>
                      </button>
                    ))}
                  </div>
                )}
                <div className="flex justify-end pt-1">
                  <Button variant="ghost" onClick={onClose}>
                    {t('records.cancel')}
                  </Button>
                </div>
              </div>
            ) : (
              <form ref={details} className="flex flex-col gap-3" onSubmit={submit}>
                {error && !shownByField ? <Notice tone="danger" title={t('account.refused')} description={error.message} /> : null}
                <div className={cn('flex items-center gap-3 rounded-md border px-3 py-2', startError ? 'border-danger' : 'border-border')} data-testid="client-start-chosen">
                  <span className="inline-flex size-8 shrink-0 items-center justify-center rounded-full bg-chip text-text-muted">
                    <Icon icon={chosen?.kind === 'snapshot' ? Camera : chosen?.kind === 'starter' ? Store : Plus} size="sm" />
                  </span>
                  <span className="flex min-w-0 flex-1 flex-col">
                    <span className="text-small text-text-muted">{t('agency.clients.startFrom')}</span>
                    <span className="truncate text-body-medium text-text">{chosen?.name}</span>
                    {startError ? <span role="alert" className="text-small text-danger">{startError}</span> : null}
                  </span>
                  <Button size="sm" variant="ghost" onClick={() => setStep('start')} data-testid="client-start-change">
                    {t('agency.clients.changeStart')}
                  </Button>
                </div>
                <FieldRow label={t('agency.clients.businessName')} htmlFor="client-name" error={error?.fieldMessage('name') ?? null}>
                  <Input id="client-name" autoFocus value={name} onChange={(e) => setName(e.target.value)} />
                </FieldRow>
                <PlanRoomHint error={error} path="name" />
                <FieldRow label={t('agency.contact.name')} htmlFor="client-contact-name" error={fieldError('contactName')}>
                  <Input id="client-contact-name" value={contactName} onChange={(e) => setContactName(e.target.value)} autoComplete="off" />
                </FieldRow>
                <div className="grid grid-cols-1 gap-3 sm:grid-cols-2">
                  <FieldRow label={t('agency.contact.email')} htmlFor="client-email" error={fieldError('email')}>
                    <Input id="client-email" inputMode="email" value={email} onChange={(e) => setEmail(e.target.value)} autoComplete="off" aria-describedby="client-email-invite-help" />
                    <label className="flex items-start gap-2 text-small text-text-secondary" data-testid="client-invite-owner">
                      <Checkbox checked={inviteOwner && filled(email)} disabled={!filled(email)} onCheckedChange={(value) => setInviteOwner(value === true)} className="mt-0.5" />
                      <span id="client-email-invite-help">{filled(email) ? t('agency.contact.inviteThem', { email: email.trim() }) : t('agency.contact.inviteHelp')}</span>
                    </label>
                  </FieldRow>
                  <FieldRow label={t('agency.contact.phone')} htmlFor="client-phone" error={fieldError('phone')}>
                    <Input id="client-phone" inputMode="tel" placeholder={examplePhone(country || deviceRegion())} value={phone} onChange={(e) => setPhone(e.target.value)} autoComplete="off" />
                  </FieldRow>
                </div>
                <FieldRow label={t('agency.contact.website')} htmlFor="client-website" error={fieldError('website')}>
                  <Input id="client-website" inputMode="url" placeholder={t('agency.contact.websitePlaceholder')} value={website} onChange={(e) => setWebsite(e.target.value)} autoComplete="off" />
                </FieldRow>
                <FieldRow label={t('agency.client.field.street')} htmlFor="client-street" error={addressError('address.lines')}>
                  <Input id="client-street" value={line1} onChange={(e) => setLine1(e.target.value)} autoComplete="off" />
                </FieldRow>
                <FieldRow label={t('agency.client.field.line2')} htmlFor="client-line2">
                  <Input id="client-line2" value={line2} onChange={(e) => setLine2(e.target.value)} autoComplete="off" />
                </FieldRow>
                <div className="grid grid-cols-1 gap-3 sm:grid-cols-2">
                  <FieldRow label={t('agency.client.field.city')} htmlFor="client-city" error={addressError('address.city')}>
                    <Input id="client-city" value={city} onChange={(e) => setCity(e.target.value)} autoComplete="off" />
                  </FieldRow>
                  <FieldRow label={t('agency.client.field.postalCode')} htmlFor="client-postal" error={addressError('address.postalCode')}>
                    <Input id="client-postal" value={postal} onChange={(e) => setPostal(e.target.value)} autoComplete="off" />
                  </FieldRow>
                  <FieldRow label={t('agency.client.field.region')} htmlFor="client-region" error={addressError('address.region')}>
                    <Input id="client-region" value={region} onChange={(e) => setRegion(e.target.value)} autoComplete="off" />
                  </FieldRow>
                  <FieldRow label={t('agency.clients.country')} htmlFor="client-country" error={addressError('address.country') ?? fieldError('country')}>
                    <CountryPicker id="client-country" value={country} onChange={setCountry} />
                  </FieldRow>
                </div>
                <FieldRow label={t('agency.clients.brand')} htmlFor="client-brand" error={error?.fieldMessage('brandId') ?? null}>
                  <Select value={brandId} onValueChange={setBrandId}>
                    <SelectTrigger id="client-brand">
                      <SelectValue />
                    </SelectTrigger>
                    <SelectContent>
                      <SelectItem value="default">
                        {(() => {
                          const main = brands.data?.brands.find((b) => b.isDefault);
                          return main ? t('agency.clients.defaultBrandNamed', { name: main.name }) : t('agency.clients.defaultBrand');
                        })()}
                      </SelectItem>
                      {(brands.data?.brands ?? []).filter((b) => !b.isDefault).map((b) => (
                        <SelectItem key={b.id} value={b.id}>
                          {b.name}
                        </SelectItem>
                      ))}
                    </SelectContent>
                  </Select>
                </FieldRow>
                <FieldRow label={t('agency.clients.timeZone')} htmlFor="client-zone" error={error?.fieldMessage('timeZone') ?? null}>
                  <ZonePicker id="client-zone" value={zoneShown} onChange={setPicked} label={t('agency.clients.timeZone')} testId="client-zone" />
                </FieldRow>
                <FieldRow label={t('profile.currency')} htmlFor="client-currency" error={error?.fieldMessage('currency') ?? null}>
                  <CurrencyPicker id="client-currency" value={currencyShown ?? ''} onChange={setCurrency} placeholder={accountCurrency ? t('profile.currencyAccountNamed', { currency: accountCurrency }) : t('profile.currencyAccount')} testId="client-currency" />
                </FieldRow>
                <FieldRow label={t('agency.clients.plan')} htmlFor="client-plan" error={error?.fieldMessage('clientPlanId') ?? null}>
                  <Select value={planId} onValueChange={setPlanId}>
                    <SelectTrigger id="client-plan">
                      <SelectValue />
                    </SelectTrigger>
                    <SelectContent>
                      <SelectItem value="none">{t('agency.clients.noPlan')}</SelectItem>
                      {plansHere.map((p) => (
                        <SelectItem key={p.id} value={p.id}>
                          {p.name}
                        </SelectItem>
                      ))}
                    </SelectContent>
                  </Select>
                  <PlanStart plan={plansHere.find((p) => p.id === planId)} />
                </FieldRow>
                <div className="flex justify-between gap-2 pt-1">
                  <Button variant="ghost" onClick={() => setStep('start')} data-testid="create-client-back">
                    <Icon icon={ChevronLeft} size="sm" className="rtl:-scale-x-100" />
                    {t('agency.clients.back')}
                  </Button>
                  <span className="flex gap-2">
                    <Button variant="ghost" onClick={onClose}>
                      {t('records.cancel')}
                    </Button>
                    <Button variant="primary" type="submit" disabled={!name.trim() || busy} data-testid="create-client-submit">
                      {t('agency.clients.createSubmit')}
                    </Button>
                  </span>
                </div>
              </form>
            )}
          </>
        )}
      </DialogContent>
    </Dialog>
  );
}

function TagsDialog({ action, clients, known, onClose, onDone }: { action: TagAction | null; clients: readonly Row[]; known: readonly string[]; onClose: () => void; onDone: () => void }) {
  const { t } = useApp();
  const { change } = useSettingsChange();
  const [typed, setTyped] = useState('');
  const [tags, setTags] = useState<string[]>([]);
  const [seen, setSeen] = useState(action);
  if (action !== seen) {
    setSeen(action);
    setTyped('');
    setTags([]);
  }
  const same = (a: string, b: string) => a.toLowerCase() === b.toLowerCase();
  const has = (list: readonly string[], tag: string) => list.some((x) => same(x, tag));
  const choose = (tag: string) => {
    const name = tag.trim();
    if (name && !has(tags, name)) setTags([...tags, name]);
    setTyped('');
  };
  const carried = [...new Set(clients.flatMap((c) => c.tags))].sort((a, b) => a.localeCompare(b));
  const offered = (action === 'remove' ? carried : known.filter((tag) => !clients.every((c) => has(c.tags, tag)))).filter((tag) => !has(tags, tag));
  const match = typed.trim().toLowerCase();
  const suggestions = match ? offered.filter((tag) => tag.toLowerCase().includes(match)) : offered;
  const sending = typed.trim() && !has(tags, typed.trim()) ? [...tags, typed.trim()] : tags;
  const one = clients.length === 1 ? clients[0] : undefined;
  const title =
    action === 'remove'
      ? one
        ? t('agency.clients.removeTagsFrom', { name: one.name })
        : t('agency.clients.removeTagsTitle', { count: clients.length })
      : one
        ? t('agency.clients.addTagsTo', { name: one.name })
        : t('agency.clients.addTagsTitle', { count: clients.length });
  return (
    <FormDialog
      open={action !== null}
      onClose={onClose}
      testId="clients-bulk-tag-dialog"
      title={title}
      submit={action === 'remove' ? t('agency.clients.removeTags') : t('agency.clients.addTags')}
      disabled={sending.length === 0 || clients.length === 0}
      fields={['tags']}
      onSubmit={async () => {
        if (action === null) return null;
        const input = { ids: clients.map((c) => c.id), tags: sending };
        const words = { tags: sending.join(', '), count: clients.length };
        const refresh = ['clients.list', 'clients.get'];
        const onError = () => true;
        const result =
          action === 'remove'
            ? await change({ tool: 'clients.tags.remove', input, done: () => t('agency.clients.tagsRemoved', words), refresh, manage: false, onError })
            : await change({ tool: 'clients.tags.add', input, done: () => t('agency.clients.tagsAdded', words), refresh, manage: false, onError });
        if (!result.ok) return result.error;
        onDone();
        return null;
      }}
    >
      {(error) => (
        <div className="flex flex-col gap-3">
          <FieldRow label={action === 'remove' ? t('agency.clients.tagsToRemove') : t('agency.clients.tagsToAdd')} htmlFor="clients-bulk-tag-name" error={error?.fieldMessage('tags') ?? null}>
            <Input
              id="clients-bulk-tag-name"
              autoFocus
              autoComplete="off"
              value={typed}
              placeholder={t('agency.clients.tagPlaceholder')}
              onChange={(e) => setTyped(e.target.value)}
              onKeyDown={(e) => {
                if ((e.key === 'Enter' || e.key === ',') && typed.trim()) {
                  e.preventDefault();
                  choose(typed);
                }
              }}
              data-testid="clients-bulk-tag-name"
            />
          </FieldRow>
          {tags.length > 0 ? (
            <div className="flex flex-wrap gap-1" data-testid="clients-tags-chosen">
              {tags.map((tag) => (
                <Tag key={tag} removeLabel={t('agency.clients.tagUnchoose', { tag })} onRemove={() => setTags(tags.filter((x) => x !== tag))}>
                  {tag}
                </Tag>
              ))}
            </div>
          ) : null}
          {suggestions.length > 0 ? (
            <div className="flex flex-col gap-1">
              <span className="text-small text-text-muted">{action === 'remove' ? t('agency.clients.tagsCarried') : t('agency.clients.tagsSuggested')}</span>
              <div className="flex flex-wrap gap-1" data-testid="clients-tags-suggested">
                {suggestions.slice(0, 30).map((tag) => (
                  <button key={tag} type="button" className="rounded-sm" onClick={() => choose(tag)} aria-label={t('agency.clients.tagChoose', { tag })}>
                    <Tag>{tag}</Tag>
                  </button>
                ))}
              </div>
            </div>
          ) : null}
        </div>
      )}
    </FormDialog>
  );
}

function ClientCards({ clients, planName, onTag, onSwitch }: { clients: readonly Row[]; planName: (id: string | null) => string; onTag: (tag: string) => void; onSwitch: (id: string) => void }) {
  const { t, format } = useApp();
  return (
    <ul className="flex flex-col" data-testid="clients-cards">
      {clients.map((c) => (
        <li key={c.id} className="relative flex items-start gap-3 border-b border-border px-3 py-2.5 last:border-b-0" data-client={c.name}>
          <div className="flex min-w-0 flex-1 flex-col gap-1">
            <span className="flex min-w-0 items-center gap-2">
              <AppLink href={`/agency/sub-accounts/${c.id}`} className="truncate text-body-medium text-text after:absolute after:inset-0">
                {c.name}
              </AppLink>
              {c.operatingBusiness && <Badge>{t('agency.clients.ownBusiness')}</Badge>}
            </span>
            <NeedsAttention client={c} />
            <span className="truncate text-small text-text-secondary">{[planName(c.clientPlanId), format.date(new Date(c.createdAt))].filter(Boolean).join(' · ')}</span>
            {c.tags.length > 0 ? (
              <div className="relative z-10 flex flex-wrap gap-1">
                {c.tags.map((tag) => (
                  <button key={tag} type="button" onClick={() => onTag(tag)} className="rounded-sm">
                    <Tag>{tag}</Tag>
                  </button>
                ))}
              </div>
            ) : null}
          </div>
          {c.deletedAt ? null : (
            <Button size="sm" variant="secondary" className="relative z-10 shrink-0" onClick={() => onSwitch(c.id)} data-testid={`switch-to-${c.name}`}>
              {t('agency.clients.switchTo')}
            </Button>
          )}
        </li>
      ))}
    </ul>
  );
}
