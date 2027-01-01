// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Button, cn, Dialog, DialogClose, DialogContent, EmptyState, Icon, Input, Notice, PageHeader, Skeleton } from '@mados/ui';
import { useNavigate, useParams, useSearch } from '@tanstack/react-router';
import { Plus, Search, Settings2, SlidersHorizontal, Target, X } from 'lucide-react';
import { lazy, Suspense, useMemo, useRef, useState, type ReactNode } from 'react';
import { useListSearch } from '../shared/list-search.ts';
import { IfMay } from '../shared/may.tsx';
import { useOptionalApi, useToolQuery } from '../api/api-context.tsx';
import { useApp } from '../app-context.tsx';
import { areaCommands } from '../areas/index.ts';
import { AddOpportunityDialog } from '../opportunities/add-dialog.tsx';
import { Board, DEFAULT_CARD_FIELDS, useBoardColumns } from '../opportunities/board.tsx';
import { CardFieldsDialog } from '../opportunities/card-fields.tsx';
import { BulkLostReason, usePipelines, type Pipeline } from '../opportunities/shared.tsx';
import { smartTagFields, useSmartTags } from '../opportunities/smart-tags.tsx';
import { ALL_PIPELINES, SORTS, SortMenu, StatusViews, TopBar, type OpportunitiesView, type SortId } from '../opportunities/top-bar.tsx';
import { OPPORTUNITY_STATUSES, opportunityKind } from '../records/kinds.ts';
import { EMPTY_FILTER, FilterBuilder, type FilterDraft } from '../records/list/filter-builder.tsx';
import { buildFilter, RecordList, type QuickFilter } from '../records/list/record-list.tsx';
import { linkedFields, useReadsContacts } from '../records/list/linked-fields.ts';
import { draftOf, SaveSmartListDialog, SmartListTabs, type SmartList } from '../records/list/smart-lists.tsx';
import { allFields, type FieldRef } from '../records/values.tsx';
import { ModulePage } from '../pages/module-page.tsx';
import { ImportDialog, ListBulkActions } from './list-actions.tsx';

import { type OpportunitiesSearch } from './search.ts';
import { ForecastView } from './forecast.tsx';
import { screens } from '../routes/screens.ts';

const EXPORTABLE = new Set(['name', 'pipelineId', 'stageId', 'status', 'lostReason', 'value', 'expectedCloseDate', 'closedOn', 'source', 'ownerId', 'followerIds', 'tags', 'createdAt', 'stageEnteredAt', 'statusChangedAt', 'updatedAt', 'closeDateSlips', 'closeDateSlipDays', 'forecastProbability', 'daysSinceStageChange', 'daysSinceStatusChange', 'daysSinceUpdate']);
const PipelineDialog = lazy(async () => ({ default: (await screens['opportunities/pipelines']()).PipelineDialog }));
const OpportunityPage = lazy(async () => ({ default: (await import('./opportunity-page.tsx')).OpportunityPage }));

const OPPORTUNITY_IMPORT = [
  'name',
  'pipeline',
  'stage',
  'status',
  'lostReason',
  'value',
  'currency',
  'expectedCloseDate',
  'closedOn',
  'source',
  'tags',
  'ownerEmail',
  'followerEmails',
  'email',
  'phone',
  'firstName',
  'lastName',
] as const;
const OPPORTUNITY_ALIASES: Readonly<Record<string, readonly string[]>> = {
  name: ['Opportunity Name', 'Deal Name', 'Deal'],
  pipeline: ['Pipeline Name'],
  stage: ['Deal Stage', 'Pipeline Stage', 'Stage Name'],
  value: ['Lead Value', 'Opportunity Value', 'Deal Value', 'Amount'],
  source: ['Lead Source', 'Opportunity Source'],
  email: ['Contact Email', 'Email Address'],
  phone: ['Contact Phone', 'Phone Number'],
};

const LIST_COLUMNS = ['linked.contact.name', 'stageId', 'value', 'status', 'ownerId', 'expectedCloseDate', 'tags', 'smartTags', 'createdAt'];

const FORECAST_TAB = areaCommands.some((c) => c.path === 'opportunities?view=forecast');

export function OpportunitiesScreen() {
  const { subAccountId } = useParams({ from: '/s/$subAccountId/opportunities' });
  const api = useOptionalApi();
  if (!api) return <ModulePage module="opportunities" />;
  return <Opportunities key={subAccountId} subAccountId={subAccountId} />;
}

function useStatusFilters(): QuickFilter[] {
  const { t } = useApp();
  return useMemo(() => OPPORTUNITY_STATUSES.map((status) => ({ id: status, label: t(`records.opportunity.status.${status}`), filter: { field: 'status', op: 'is', value: status } })), [t]);
}

function Opportunities({ subAccountId }: { subAccountId: string }) {
  const { t } = useApp();
  const navigate = useNavigate();
  const search = useSearch({ from: '/s/$subAccountId/opportunities' });
  const pipelines = usePipelines();
  const [adding, setAdding] = useState(false);
  const [importing, setImporting] = useState<{ pipeline: Pipeline; open: boolean } | null>(null);
  const [makingPipeline, setMakingPipeline] = useState(false);
  const list = pipelines.data?.pipelines ?? [];
  const pipeline = list.find((p) => p.id === search.pipeline) ?? list[0];
  const view = search.view ?? 'board';
  const recordKind = useMemo(() => opportunityKind(list), [list]);
  const smartTags = useSmartTags(pipeline?.id ?? null);
  const kind = useMemo(() => ({ ...recordKind, standardFields: [...recordKind.standardFields, ...smartTagFields(pipeline ? (smartTags.data?.smartTags ?? []) : [])] }), [recordKind, smartTags.data, pipeline]);
  const listKind = useMemo(() => ({ ...kind, defaultColumns: LIST_COLUMNS, bulkExtra: BulkLostReason }), [kind]);
  const statusFilters = useStatusFilters();

  const go = (next: OpportunitiesSearch) => void navigate({ to: '/s/$subAccountId/opportunities', params: { subAccountId }, search: { ...search, ...next } });

  if (pipelines.error && !pipelines.data) {
    return (
      <div className="p-6">
        <Notice tone="danger" title={t('records.list.error', { records: t('records.opportunity.many') })} description={pipelines.error.message} />
      </div>
    );
  }
  if (!pipelines.data) {
    return (
      <div className="flex flex-col gap-3 p-6" data-testid="opportunities-loading">
        <Skeleton className="w-48" />
        <Skeleton className="h-40 w-full rounded-md" />
      </div>
    );
  }
  if (!pipeline) {
    return (
      <div data-testid="module-opportunities">
        <PageHeader title={t('module.opportunities')} />
        <EmptyState
          size="page"
          icon={Target}
          title={t('opportunities.noPipelines')}
          action={
            <IfMay tool="pipelines.create">
              <Button variant="primary" onClick={() => setMakingPipeline(true)} data-testid="add-pipeline">
                <Icon icon={Plus} size="sm" />
                {t('opportunities.addPipeline')}
              </Button>
            </IfMay>
          }
        />
        <Suspense fallback={null}>
          <PipelineDialog pipeline={makingPipeline ? 'new' : null} onClose={() => setMakingPipeline(false)} />
        </Suspense>
      </div>
    );
  }

  const views: OpportunitiesView[] = FORECAST_TAB ? (view === 'forecast' ? [] : ['board', 'list']) : ['board', 'list', 'forecast'];
  const topBar = (count?: ReactNode) => (
    <TopBar
      subAccountId={subAccountId}
      pipeline={pipeline}
      onPipeline={(id) => go({ pipeline: id })}
      {...(count ? { count } : {})}
      view={view}
      views={views}
      onView={(next) => go({ view: next })}
      onImport={() => setImporting({ pipeline, open: true })}
      onAdd={() => setAdding(true)}
      all={{ offered: view === 'forecast', chosen: search.pipeline === ALL_PIPELINES }}
    />
  );
  const everyPipeline = view === 'forecast' && search.pipeline === ALL_PIPELINES;

  return (
    <>
      {view === 'forecast' ? (
        <ForecastView key={everyPipeline ? ALL_PIPELINES : pipeline.id} pipeline={everyPipeline ? null : pipeline} pipelines={list} subAccountId={subAccountId} top={topBar()} />
      ) : view === 'list' ? (
        <div className="flex min-h-full flex-col" data-testid="opportunities-list">
          {topBar()}
          <RecordList
            key={pipeline.id}
            kind={listKind}
            subAccountId={subAccountId}
            baseFilter={{ field: 'pipelineId', op: 'is', value: pipeline.id }}
            quickFilters={statusFilters}
            initialQuickFilter="open"
            bulkActions={(bulk) => <ListBulkActions kind={listKind} subAccountId={subAccountId} bulk={bulk} lead={['name']} allowed={(key) => EXPORTABLE.has(key) || !listKind.standardFields.some((f) => f.key === key)} />}
          />
        </div>
      ) : (
        <BoardScreen key={pipeline.id} pipeline={pipeline} kind={kind} subAccountId={subAccountId} topBar={topBar} statusFilters={statusFilters} />
      )}
      <AddOpportunityDialog pipeline={pipeline} subAccountId={subAccountId} open={adding} onClose={() => setAdding(false)} />
      {importing !== null ? (
        <ImportDialog
          open={importing.open}
          onClose={() => setImporting({ ...importing, open: false })}
          config={{
            kind: 'opportunity',
            tools: { start: 'opportunities.import.start', get: 'opportunities.import.get', cancel: 'opportunities.import.cancel' },
            rowResults: true,
            standard: [
              ...OPPORTUNITY_IMPORT.map((key) => ({ key, label: t(`crm.import.opportunity.${key}`), aliases: OPPORTUNITY_ALIASES[key] ?? [] })),
              { key: 'fullName', label: t('crm.import.fullName'), aliases: ['Contact Name', 'Full Name', 'Customer Name', 'Client Name'], unless: ['firstName', 'lastName'] },
            ],
            scope: { pipelineId: importing.pipeline.id },
            options: 'none',
            refresh: ['opportunities.list', 'opportunities.get', 'contacts.list'],
            title: t('crm.import.into', { pipeline: importing.pipeline.name }),
          }}
        />
      ) : null}
    </>
  );
}

function BoardScreen({
  pipeline,
  kind,
  subAccountId,
  topBar,
  statusFilters,
}: {
  pipeline: Pipeline;
  kind: ReturnType<typeof opportunityKind>;
  subAccountId: string;
  topBar: (count?: ReactNode) => ReactNode;
  statusFilters: QuickFilter[];
}) {
  const { t, format } = useApp();
  const [draft, setDraft] = useState<FilterDraft>(EMPTY_FILTER);
  const { query: words, input: searchInput } = useListSearch();
  const [hasSearch, setHasSearch] = useState(false);
  const [status, setStatus] = useState<string | null>('open');
  const [sortId, setSortId] = useState<SortId | null>(null);
  const [toolsOpen, setToolsOpen] = useState(false);
  const [open, setOpen] = useState<string | null>(null);
  const [choosingFields, setChoosingFields] = useState(false);
  const [smartListId, setSmartListId] = useState<string | null>(null);
  const [savingList, setSavingList] = useState(false);
  const [addingIn, setAddingIn] = useState<string | null>(null);
  const navigate = useNavigate();
  const smartLists = useToolQuery('records.smart-lists.list', { kind: kind.kind });
  const openList = smartLists.data?.smartLists.find((list) => list.id === smartListId) ?? null;
  const [listById, setListById] = useState<string | null>(null);
  const openSmartList = (list: SmartList | null) => {
    const conditions = list ? draftOf(list.filter) : null;
    setSmartListId(list?.id ?? null);
    setListById(list && conditions === null ? list.id : null);
    setDraft(conditions ?? EMPTY_FILTER);
  };
  const closeRef = useRef<HTMLButtonElement>(null);
  const fieldsQuery = useToolQuery('custom-fields.list', { kind: kind.kind });
  const linkLabels = useToolQuery('records.link-labels.list', {});
  const readsContacts = useReadsContacts();
  const fields = useMemo(() => allFields(kind, [...(fieldsQuery.data?.fields ?? []), ...linkedFields(t, kind.kind, linkLabels.data?.labels ?? [], readsContacts)]), [kind, fieldsQuery.data, linkLabels.data, t, readsContacts]);
  const labelOf = (ref: FieldRef) => (ref.source === 'standard' ? t(ref.field.label) : ref.field.name);

  const filter = buildFilter(draft, words, statusFilters.find((s) => s.id === status)?.filter);
  const sort = useMemo(() => (sortId ? [SORTS[sortId]] : []), [sortId]);
  const pages = useBoardColumns(pipeline, filter, sort, listById);
  const count = pages.count === undefined ? undefined : t('opportunities.count', { count: format.number(pages.count) });
  const chosen = pages.cardFields?.length ? pages.cardFields : DEFAULT_CARD_FIELDS;

  return (
    <div className="flex h-full min-h-0 flex-col" data-testid="opportunities-board">
      <PageHeader title={t('module.opportunities')} />
      {topBar(count)}
      <div className="flex shrink-0 items-center border-b border-border px-4 md:px-6" data-testid="board-smart-lists">
        <SmartListTabs
          allLabel={t('records.smartLists.allTab')}
          allMenuLabel={t('records.smartLists.all', { records: t('records.opportunity.many') })}
          lists={smartLists.data?.smartLists ?? []}
          openId={smartListId}
          onOpen={openSmartList}
          onAdd={() => setSavingList(true)}
          onSave={null}
          onManage={() => void navigate({ to: '/s/$subAccountId/settings/$section', params: { subAccountId, section: 'smart-lists' } })}
        />
        {count ? <span className="ms-2 hidden shrink-0 text-caption text-text-secondary tabular-nums max-sm:pointer-coarse:inline">{count}</span> : null}
      </div>
      <SaveSmartListDialog
        open={savingList}
        kind={kind}
        current={openList}
        asNew
        query={{ filter: buildFilter(draft, '') ?? null, columns: [], sort: [], inDraft: true }}
        onClose={(saved) => {
          setSavingList(false);
          if (saved) setSmartListId(saved.id);
        }}
      />
      <div className="mx-4 flex shrink-0 items-end gap-1 border-b border-border md:mx-6">
        <StatusViews views={statusFilters} value={status} onChange={setStatus} />
        <Button
          variant={toolsOpen || draft.conditions.length > 0 || sortId || hasSearch ? 'secondary' : 'ghost'}
          size="icon"
          className="hidden max-sm:pointer-coarse:inline-flex"
          aria-label={t('opportunities.board.tools')}
          aria-expanded={toolsOpen}
          aria-controls="opportunities-board-tools"
          onClick={() => setToolsOpen(!toolsOpen)}
        >
          <Icon icon={SlidersHorizontal} size="sm" />
        </Button>
      </div>
      <div id="opportunities-board-tools" className={cn('flex flex-wrap items-center gap-2 px-4 py-3 md:px-6', !toolsOpen && 'max-sm:pointer-coarse:hidden')} role="toolbar" aria-label={t('records.list.toolbar')}>
        <FilterBuilder fields={fields} value={draft} onChange={setDraft} labelOf={labelOf} />
        <SortMenu value={sortId} onChange={setSortId} />
        <div className="ms-auto flex flex-wrap items-center gap-2">
          <div className="relative w-full sm:w-64">
            <Icon icon={Search} size="sm" className="pointer-events-none absolute start-2.5 top-1/2 -translate-y-1/2 text-text-muted" />
            <Input
              type="search"
              className="ps-8"
              aria-label={t('records.list.search')}
              placeholder={t('records.list.search')}
              {...searchInput}
              onInput={(e) => setHasSearch(e.currentTarget.value !== '')}
            />
          </div>
          <Button variant="ghost" onClick={() => setChoosingFields(true)} data-testid="card-fields-button">
            <Icon icon={Settings2} size="sm" />
            {t('opportunities.cardFields.button')}
          </Button>
        </div>
      </div>
      <Board pipeline={pipeline} pages={pages} subAccountId={subAccountId} fields={fields} onOpen={setOpen} onAdd={setAddingIn} />
      <AddOpportunityDialog pipeline={pipeline} subAccountId={subAccountId} open={addingIn !== null} stageId={addingIn ?? undefined} onClose={() => setAddingIn(null)} />
      <CardFieldsDialog open={choosingFields} chosen={chosen} fields={fields} onClose={() => setChoosingFields(false)} />
      <Dialog open={open !== null} onOpenChange={(next) => (next ? undefined : setOpen(null))}>
        {open ? (
          <DialogContent
            title={t('opportunities.sheet.title')}
            hideHeader
            closeLabel={t('shell.close')}
            className="top-6 max-w-250"
            onOpenAutoFocus={(event) => {
              event.preventDefault();
              closeRef.current?.focus();
            }}
            data-testid="opportunity-sheet"
          >
            <div className="relative -m-6 max-sm:-m-4">
              <DialogClose asChild>
                <Button ref={closeRef} variant="ghost" size="icon-sm" className="absolute end-4 top-3 z-10 md:end-6" aria-label={t('shell.close')} data-testid="opportunity-sheet-close">
                  <Icon icon={X} />
                </Button>
              </DialogClose>
              <Suspense fallback={<div className="h-40" aria-busy />}>
                <OpportunityPage key={open} subAccountId={subAccountId} recordId={open} />
              </Suspense>
            </div>
          </DialogContent>
        ) : null}
      </Dialog>
    </div>
  );
}
