// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Avatar, Button, cn, EmptyState, Icon, Menu, MenuContent, MenuItem, MenuLabel, MenuSeparator, MenuTrigger, Notice, Skeleton, Tag, Tooltip } from '@mados/ui';
import { Link } from '@tanstack/react-router';
import { CalendarDays, ChevronLeft, ChevronRight, MoreHorizontal, Plus, Target, Trash2, UserPlus } from 'lucide-react';
import { memo, useCallback, useLayoutEffect, useMemo, useRef, useState, type DragEvent } from 'react';
import { ReadCache, useApi, useCachedToolRead, type Api } from '../api/api-context.tsx';
import { ToolCallError } from '../api/tools.ts';
import type { ToolInput } from '../api/tools.generated.ts';
import { useApp } from '../app-context.tsx';
import { addMicros } from '../i18n/format.ts';
import { useChange } from '../records/page/side-cards.tsx';
import type { Filter, Sort } from '../records/types.ts';
import { isEmpty, Value, valueOf, type FieldRef } from '../records/values.tsx';
import { useBusinessToday } from '../shared/business-zone.ts';
import { IfMay } from '../shared/may.tsx';
import { countRef, isCardCount, type CardCount } from './card-fields.tsx';
import { usePeople } from '../shared/people.tsx';
import { LostDialog, OPPORTUNITY_READS, StatusBadge, useOpportunityChanges, type Opportunity, type OpportunityPage, type Pipeline, type StageTotal } from './shared.tsx';
import { SMART_TAGS_COLUMN, SmartTagChips } from './smart-tags.tsx';

const COLUMN_PAGE = 25;

export const DEFAULT_CARD_FIELDS = ['value', 'expectedCloseDate', 'tags'] as const;

const PLACED = new Set(['name', 'ownerId', 'tags', 'expectedCloseDate']);

function colourOf(stage: object): string | null {
  return 'color' in stage && typeof stage.color === 'string' ? stage.color : null;
}

function columnInput(pipelineId: string, stageId: string, filter: Filter | undefined, sort: readonly Sort[], limit: number, smartListId: string | null, totals: boolean) {
  return { pipelineId, stageId, ...(filter ? { filter } : {}), ...(smartListId ? { smartListId } : {}), ...(sort.length ? { sort: [...sort] } : {}), columns: [SMART_TAGS_COLUMN], limit, ...(totals ? {} : { count: false, stageTotals: false }) };
}

const MAX_PAGE = 500;
const olderServers = new WeakSet<ReadCache>();

async function columnPage({ call, cache }: Api, input: ToolInput<'opportunities.list'>) {
  if (input.stageTotals !== false) return call('opportunities.list', input);
  if (!olderServers.has(cache)) {
    try {
      return await call('opportunities.list', input);
    } catch (error) {
      if (!(error instanceof ToolCallError && error.code === 'invalid_input' && error.body.fields?.length === 1 && error.body.fields[0]?.path === 'stageTotals')) throw error;
      olderServers.add(cache);
    }
  }
  const previous = { ...input };
  delete previous.stageTotals;
  return call('opportunities.list', previous);
}

function useColumn(input: ReturnType<typeof columnInput> | null, refreshOnJoin = true) {
  const api = useApi();
  const read = useCallback(async (asked: ReturnType<typeof columnInput>) => {
    const first = await columnPage(api, { ...asked, limit: Math.min(asked.limit, MAX_PAGE) });
    if (asked.limit <= MAX_PAGE || !first.cursor) return first;
    const opportunities = [...first.opportunities];
    let cursor: string | null = first.cursor;
    while (cursor && opportunities.length < asked.limit) {
      const limit = Math.min(MAX_PAGE, asked.limit - opportunities.length);
      const next: typeof first = await columnPage(api, { ...asked, limit, cursor, count: false, stageTotals: false });
      for (const opportunity of next.opportunities) opportunities.push(opportunity);
      cursor = next.cursor;
    }
    return { ...first, opportunities, cursor };
  }, [api]);
  return useCachedToolRead('opportunities.list', input, read, refreshOnJoin);
}

function shifted(data: OpportunityPage, column: string, card: Opportunity, from: string, to: string): OpportunityPage {
  if (column === to && data.opportunities.some((o) => o.id === card.id)) return data;
  const value = BigInt(card.value?.amountMicros ?? 0);
  const stages = data.stages?.map((s): StageTotal => {
    if (s.stageId === from) return { ...s, count: s.count - 1, ...(s.total ? { total: { ...s.total, amountMicros: addMicros(s.total.amountMicros, -value) } } : {}) };
    if (s.stageId === to) return { ...s, count: s.count + 1, ...(s.total ? { total: { ...s.total, amountMicros: addMicros(s.total.amountMicros, value) } } : {}) };
    return s;
  });
  let opportunities = data.opportunities;
  let count = data.count;
  if (column === from) {
    opportunities = opportunities.filter((o) => o.id !== card.id);
    count -= 1;
  } else if (column === to) {
    opportunities = [{ ...card, stageId: to }, ...opportunities];
    count += 1;
  }
  return { ...data, opportunities, count, ...(stages ? { stages } : {}) };
}

interface PendingMove {
  seq: number;
  card: Opportunity;
  from: string;
  to: string;
}

function useFolded(pipelineId: string): [ReadonlySet<string>, (stageId: string) => void] {
  const key = `madops.opportunities.folded.${pipelineId}`;
  const [folded, setFolded] = useState<ReadonlySet<string>>(() => {
    try {
      const saved: unknown = JSON.parse(window.localStorage.getItem(key) ?? '[]');
      return new Set(Array.isArray(saved) ? saved.filter((id): id is string => typeof id === 'string') : []);
    } catch {
      return new Set();
    }
  });
  const toggle = (stageId: string) =>
    setFolded((current) => {
      const next = new Set(current);
      if (next.has(stageId)) next.delete(stageId);
      else next.add(stageId);
      try {
        window.localStorage.setItem(key, JSON.stringify([...next]));
      } catch {
      }
      return next;
    });
  return [folded, toggle];
}

export function useBoardColumns(pipeline: Pipeline, filter: Filter | undefined, sort: readonly Sort[], smartListId: string | null) {
  const [limits, setLimits] = useState<Record<string, number>>({});
  const first = pipeline.stages[0];
  const header = useColumn(first ? columnInput(pipeline.id, first.id, filter, sort, limits[first.id] ?? COLUMN_PAGE, smartListId, true) : null, false);
  const { data, error } = header;
  const columns = useMemo(
    () => pipeline.stages.map((stage, i) => ({ stage, input: columnInput(pipeline.id, stage.id, filter, sort, limits[stage.id] ?? COLUMN_PAGE, smartListId, i === 0 || !!error) })),
    [pipeline, filter, sort, limits, smartListId, error],
  );
  const { cache } = useApi();
  const more = (id: string) => {
    const input = columns.find(({ stage }) => stage.id === id)?.input;
    if (!input) return;
    const limit = input.limit + COLUMN_PAGE;
    cache.extend(ReadCache.key('opportunities.list', input), ReadCache.key('opportunities.list', { ...input, limit }));
    setLimits((old) => ({ ...old, [id]: limit }));
  };
  const count = data?.stages?.reduce((n, s) => n + s.count, 0) ?? data?.count;
  return { columns, more, count, cardFields: data?.cardFields, stages: data?.stages };
}

export interface BoardProps {
  pipeline: Pipeline;
  pages: ReturnType<typeof useBoardColumns>;
  subAccountId: string;
  fields: readonly FieldRef[];
  onOpen?: (id: string) => void;
  onAdd?: (stageId: string) => void;
}

export function Board({ pipeline, pages, subAccountId, fields, onOpen, onAdd }: BoardProps) {
  const { t } = useApp();
  const api = useApi();
  const [lost, setLost] = useState<Opportunity | null>(null);
  const [over, setOver] = useState<string | null>(null);
  const [said, setSaid] = useState('');
  const [folded, fold] = useFolded(pipeline.id);
  const dragging = useRef<Opportunity | null>(null);
  const { move, setStatus } = useOpportunityChanges(() => undefined);
  const [pending, setPending] = useState<readonly PendingMove[]>([]);
  const moves = useRef(0);
  const saving = useRef(new Map<string, Promise<number | null>>());
  const shown = useRef(pages.columns);
  shown.current = pages.columns;

  const settle = (moved: PendingMove, saved: Opportunity | null) => {
    if (saved) {
      for (const { stage, input } of shown.current) {
        const key = ReadCache.key('opportunities.list', input);
        const entry = api.cache.get<OpportunityPage>(key);
        if (entry) api.cache.set(key, shifted(entry.data, stage.id, { ...moved.card, version: saved.version }, moved.from, moved.to));
      }
    }
    setPending((all) => all.filter((m) => m.seq !== moved.seq));
  };

  const moveTo = (card: Opportunity, stage: { id: string; name: string }) => {
    if (card.stageId === stage.id) return;
    moves.current += 1;
    const moved: PendingMove = { seq: moves.current, card, from: card.stageId, to: stage.id };
    setPending((all) => [...all, moved]);
    const before = saving.current.get(card.id) ?? Promise.resolve(card.version);
    const save = before.then(async (version) => {
      if (version === null) {
        settle(moved, null);
        return null;
      }
      const saved = await move({ ...card, version }, stage);
      settle(moved, saved);
      if (saved) setSaid(t('opportunities.moved', { name: card.name, stage: stage.name }));
      return saved ? saved.version : null;
    });
    saving.current.set(card.id, save);
    void save.finally(() => {
      if (saving.current.get(card.id) === save) saving.current.delete(card.id);
    });
  };

  const current = useRef({ moveTo, setStatus });
  useLayoutEffect(() => {
    current.current = { moveTo, setStatus };
  });
  const actions = useMemo<Pick<CardProps, 'onDragStart' | 'onMove' | 'setStatus'>>(() => ({
    onDragStart: (card) => { dragging.current = card; },
    onMove: (card, to) => current.current.moveTo(card, to),
    setStatus: (card, status, reason, refused) => current.current.setStatus(card, status, reason, refused),
  }), []);

  const onDrop = (event: DragEvent, stage: { id: string; name: string }) => {
    event.preventDefault();
    setOver(null);
    const card = dragging.current;
    dragging.current = null;
    if (card) moveTo(card, stage);
  };

  return (
    <div className="flex min-h-0 flex-1 snap-x snap-mandatory gap-3 overflow-x-auto px-4 pb-4 md:snap-none md:px-6" data-testid="board">
      <p role="status" aria-live="polite" className="sr-only" data-testid="board-announce">
        {said}
      </p>
      {pages.columns.map(({ stage, input }) => (
        <Column
          key={stage.id}
          onAdd={onAdd}
          stage={stage}
          pipeline={pipeline}
          input={input}
          stages={pages.stages}
          subAccountId={subAccountId}
          fields={fields}
          {...(onOpen ? { onOpen } : {})}
          folded={folded.has(stage.id)}
          onFold={() => fold(stage.id)}
          over={over === stage.id}
          onDragOver={(event) => {
            event.preventDefault();
            event.dataTransfer.dropEffect = 'move';
            setOver(stage.id);
          }}
          onDragLeave={() => setOver((current) => (current === stage.id ? null : current))}
          onDrop={(event) => onDrop(event, stage)}
          {...actions}
          pending={pending}
          onLost={setLost}
          onMore={() => pages.more(stage.id)}
        />
      ))}
      <LostDialog opportunity={lost} onClose={() => setLost(null)} setStatus={setStatus} />
      {pipeline.stages.length === 0 ? <EmptyState icon={Target} title={t('opportunities.board.noStages')} /> : null}
    </div>
  );
}

interface ColumnProps {
  onAdd?: ((stageId: string) => void) | undefined;
  stage: Pipeline['stages'][number];
  pipeline: Pipeline;
  input: ReturnType<typeof columnInput>;
  stages: StageTotal[] | undefined;
  subAccountId: string;
  fields: readonly FieldRef[];
  onOpen?: (id: string) => void;
  folded: boolean;
  onFold: () => void;
  over: boolean;
  onDragOver: (event: DragEvent) => void;
  onDragLeave: () => void;
  onDrop: (event: DragEvent) => void;
  onDragStart: (card: Opportunity) => void;
  onMove: (card: Opportunity, stage: { id: string; name: string }) => void;
  pending: readonly PendingMove[];
  onLost: (card: Opportunity) => void;
  setStatus: ReturnType<typeof useOpportunityChanges>['setStatus'];
  onMore: () => void;
}

function Column({ onAdd, stage, pipeline, input, stages, subAccountId, fields, onOpen, folded, onFold, over, onDragOver, onDragLeave, onDrop, onDragStart, onMove, pending, onLost, setStatus, onMore }: ColumnProps) {
  const { t, format } = useApp();
  const page = useColumn(input);
  const raw = page.data;
  const current = raw && !raw.stages && stages ? { ...raw, stages } : raw;
  const data = current ? pending.reduce<OpportunityPage>((answer, m) => shifted(answer, stage.id, m.card, m.from, m.to), current) : undefined;
  const total = data?.stages?.find((s) => s.stageId === stage.id);
  const available = total?.count ?? data?.count ?? 0;
  const cards = data?.opportunities ?? [];
  const team = usePeople(cards.length && !folded ? 'all' : 'none');
  const today = useBusinessToday();
  const chosen = page.data?.cardFields?.length ? page.data.cardFields : DEFAULT_CARD_FIELDS;
  const count = total ? format.number(total.count) : null;
  const sum = total ? (
    total.total ? (
      <span className="text-caption-medium text-text tabular-nums" dir="ltr" data-testid="stage-total" data-micros={String(total.total.amountMicros)}>
        {format.micros(total.total.amountMicros, total.total.currency)}
      </span>
    ) : null
  ) : (
    <Skeleton className="w-16" />
  );

  return (
    <section
      className={cn('flex h-full shrink-0 snap-start scroll-ms-4 flex-col gap-2 rounded-md transition-colors', folded ? 'w-11' : 'w-76', over && 'bg-accent-soft ring-1 ring-accent-border')}
      aria-label={stage.name}
      data-testid="board-column"
      data-stage={stage.name}
      data-folded={folded ? '' : undefined}
      onDragOver={onDragOver}
      onDragLeave={onDragLeave}
      onDrop={onDrop}
    >
      {folded ? (
        <header className="relative flex min-h-0 flex-1 flex-col items-center gap-2 overflow-hidden rounded-sm border border-border bg-surface py-1.5 shadow-xs">
          <Button variant="ghost" size="icon-sm" aria-label={t('opportunities.column.expand', { stage: stage.name })} onClick={onFold} data-testid="column-fold">
            <Icon icon={ChevronRight} size="sm" className="rtl:-scale-x-100" />
          </Button>
          <span className="text-caption-medium text-text-muted tabular-nums" data-testid="stage-count">
            {total ? format.number(total.count) : null}
          </span>
          <h2 className="absolute start-1/2 top-20 origin-top-left translate-x-2.5 rotate-90 whitespace-nowrap text-body-strong text-text">{stage.name}</h2>
        </header>
      ) : (
        <>
          <header className="flex flex-col gap-0.5 rounded-sm border border-border bg-surface px-3 py-2 shadow-xs">
            <div className="flex items-center justify-between gap-2">
              <h2 className="truncate text-body-strong text-text" data-colour={colourOf(stage) ?? undefined}>
                {colourOf(stage) ? <Tag colour={colourOf(stage)}>{stage.name}</Tag> : stage.name}
              </h2>
              <span className="-me-1.5 flex shrink-0 items-center">
                {onAdd ? (
                  <IfMay tool="opportunities.create">
                    <Button variant="ghost" size="icon-sm" className="text-text-muted" aria-label={t('opportunities.column.add', { stage: stage.name })} onClick={() => onAdd(stage.id)} data-testid="column-add">
                      <Icon icon={Plus} size="sm" />
                    </Button>
                  </IfMay>
                ) : null}
                <Button variant="ghost" size="icon-sm" className="text-text-muted" aria-label={t('opportunities.column.fold', { stage: stage.name })} onClick={onFold} data-testid="column-fold">
                  <Icon icon={ChevronLeft} size="sm" className="rtl:-scale-x-100" />
                </Button>
              </span>
            </div>
            <div className="flex items-center gap-2 text-caption">
              <span className="text-text-muted tabular-nums" data-testid="stage-count">
                {count ?? <Skeleton className="w-20" />}
              </span>
              {sum}
            </div>
          </header>
          <ol className="flex min-h-24 flex-1 flex-col gap-2 overflow-y-auto pb-2" aria-busy={page.loading || page.refreshing}>
            {page.loading ? <Skeleton className="h-24 w-full rounded-md" /> : null}
            {page.error ? <Notice tone="danger" title={t('records.list.error', { records: t('records.opportunity.many') })} description={page.error.message} /> : null}
            {cards.map((card) => (
              <Card key={card.id} card={card} team={team} today={today} pipeline={pipeline} subAccountId={subAccountId} chosen={chosen} fields={fields} onOpen={onOpen} onDragStart={onDragStart} onMove={onMove} onLost={onLost} setStatus={setStatus} />
            ))}
            {data && cards.length < available ? (
              <Button variant="ghost" size="sm" onClick={onMore}>
                {t('opportunities.board.more', { count: format.number(available - cards.length) })}
              </Button>
            ) : null}
          </ol>
        </>
      )}
    </section>
  );
}

interface CardProps {
  team: ReturnType<typeof usePeople>;
  today: string;
  card: Opportunity;
  pipeline: Pipeline;
  subAccountId: string;
  chosen: readonly string[];
  fields: readonly FieldRef[];
  onOpen: ((id: string) => void) | undefined;
  onDragStart: (card: Opportunity) => void;
  onMove: (card: Opportunity, stage: { id: string; name: string }) => void;
  onLost: (card: Opportunity) => void;
  setStatus: ReturnType<typeof useOpportunityChanges>['setStatus'];
}

const Card = memo(function Card({ card, team, today, pipeline, subAccountId, chosen, fields, onOpen, onDragStart, onMove, onLost, setStatus }: CardProps) {
  const { t, format } = useApp();
  const api = useApi();
  const change = useChange();
  const [actionsUsed, setActionsUsed] = useState(false);
  const remove = (opportunity: Opportunity) =>
    change({
      tool: 'opportunities.delete',
      input: { id: opportunity.id },
      done: t('records.page.deleted', { name: opportunity.name }),
      after: () => api.cache.invalidate(...OPPORTUNITY_READS),
    });
  const labelOf = (ref: FieldRef) => (ref.source === 'standard' ? t(ref.field.label) : ref.field.name);
  const lines = chosen
    .filter((key) => !PLACED.has(key))
    .map((key): FieldRef | CardCount | undefined => (isCardCount(key) ? (typeof card.fields[key] === 'number' ? key : undefined) : fields.find((ref) => ref.field.key === key)))
    .filter((line): line is FieldRef | CardCount => line !== undefined && (typeof line === 'string' || line.field.key === 'value' || !isEmpty(valueOf(card, line))));
  const close = chosen.includes('expectedCloseDate') ? (card.expectedCloseDate ?? null) : null;
  const overdue = close !== null && card.status === 'open' && close < today;
  const tags = chosen.includes('tags') ? card.tags : [];

  return (
    <li
      draggable
      onDragStart={(event) => {
        event.dataTransfer.setData('text/plain', card.id);
        event.dataTransfer.effectAllowed = 'move';
        onDragStart(card);
      }}
      className="flex cursor-grab flex-col gap-2 rounded-md border border-border bg-surface p-3 shadow-xs transition-colors hover:border-border-strong active:cursor-grabbing"
      data-testid="board-card"
      data-name={card.name}
    >
      <div className="flex items-start justify-between gap-2">
        <Link
          to="/s/$subAccountId/opportunities/$recordId"
          params={{ subAccountId, recordId: card.id }}
          className="line-clamp-2 min-w-0 text-body-medium text-text hover:text-text-accent"
          onClick={(event) => {
            if (!onOpen || event.metaKey || event.ctrlKey || event.shiftKey || event.altKey || event.button !== 0) return;
            event.preventDefault();
            onOpen(card.id);
          }}
          data-testid="board-card-open"
        >
          {card.name}
        </Link>
        <OwnerButton card={card} team={team} />
      </div>
      {lines.length ? (
        <dl className="flex flex-col gap-1">
          {lines.map((ref) =>
            typeof ref === 'string' ? (
              <div key={ref} className="flex min-w-0 items-baseline gap-2" data-testid="card-count" data-key={ref}>
                <dt className="w-24 shrink-0 truncate text-caption text-text-muted">{labelOf(countRef(ref))}</dt>
                <dd className="min-w-0 truncate text-small text-text tabular-nums">{format.number(Number(card.fields[ref]))}</dd>
              </div>
            ) : (
              <div key={ref.field.key} className="flex min-w-0 items-baseline gap-2">
                <dt className={ref.field.key === 'value' ? 'sr-only' : 'w-24 shrink-0 truncate text-caption text-text-muted'}>{labelOf(ref)}</dt>
                <dd className={cn('min-w-0 truncate', ref.field.key === 'value' ? 'text-body-medium text-text tabular-nums' : 'text-small text-text')} dir={ref.field.key === 'value' ? 'ltr' : undefined}>
                  {ref.field.key === 'value' ? (card.value ? format.micros(card.value.amountMicros, card.value.currency) : null) : <Value of={ref} row={card} />}
                </dd>
              </div>
            ),
          )}
        </dl>
      ) : null}
      <SmartTagChips tags={card.smartTags ?? []} />
      <div className="flex min-h-7 items-center gap-2">
        <div className="flex min-w-0 flex-1 flex-wrap items-center gap-x-2 gap-y-1">
          {card.status === 'open' ? null : <StatusBadge status={card.status} />}
          {close ? (
            <span className={cn('inline-flex items-center gap-1 text-caption tabular-nums', overdue ? 'text-danger' : 'text-text-muted')} data-testid="card-close-date">
              <Icon icon={CalendarDays} size="xs" />
              {overdue ? t('opportunities.card.overdue', { date: format.calendarDate(new Date(`${close}T12:00:00Z`)) }) : format.calendarDate(new Date(`${close}T12:00:00Z`))}
            </span>
          ) : null}
          {tags.slice(0, 2).map((tag) => (
            <Tag key={tag.id} colour={tag.color} className="max-w-28 truncate">
              {tag.name}
            </Tag>
          ))}
          {tags.length > 2 ? <span className="text-caption text-text-muted tabular-nums">{t('opportunities.card.moreTags', { count: String(tags.length - 2) })}</span> : null}
        </div>
        <Menu onOpenChange={(open) => { if (open) setActionsUsed(true); }}>
          <MenuTrigger asChild>
            <Button variant="ghost" size="icon-sm" className="-me-1.5 shrink-0 text-text-muted" aria-label={t('opportunities.card.actions', { name: card.name })} data-testid="card-menu">
              <Icon icon={MoreHorizontal} size="sm" />
            </Button>
          </MenuTrigger>
          {actionsUsed ? (
            <MenuContent>
              <MenuLabel>{t('opportunities.card.moveTo')}</MenuLabel>
              {pipeline.stages
                .filter((s) => s.id !== card.stageId)
                .map((s) => (
                  <MenuItem key={s.id} onSelect={() => onMove(card, s)} data-testid="card-move">
                    {s.name}
                  </MenuItem>
                ))}
              <MenuSeparator />
              {card.status === 'open' ? (
                <>
                  <MenuItem onSelect={() => void setStatus(card, 'won')}>{t('opportunities.won')}</MenuItem>
                  <MenuItem onSelect={() => onLost(card)}>{t('opportunities.lost')}</MenuItem>
                  <MenuItem onSelect={() => void setStatus(card, 'abandoned')} data-testid="card-abandon">
                    {t('opportunities.abandoned')}
                  </MenuItem>
                </>
              ) : (
                <MenuItem onSelect={() => void setStatus(card, 'open')}>{t('opportunities.reopen')}</MenuItem>
              )}
              <IfMay tool="opportunities.delete">
                <MenuSeparator />
                <MenuItem className="text-danger" onSelect={() => void remove(card)} data-testid="card-delete">
                  <Icon icon={Trash2} size="sm" />
                  {t('opportunities.card.delete')}
                </MenuItem>
              </IfMay>
            </MenuContent>
          ) : null}
        </Menu>
      </div>
    </li>
  );
});

function OwnerButton({ card, team }: Pick<CardProps, 'card' | 'team'>) {
  const [used, setUsed] = useState(false);
  const { t } = useApp();
  const api = useApi();
  const { session } = api;
  const change = useChange();
  const { people, byId } = team;
  const owner = card.ownerId ? byId(card.ownerId) : undefined;
  const ownerName = card.ownerId === null ? null : card.ownerId === session.userId ? t('shared.person.you') : (owner?.name ?? t('shared.person.someone'));
  const assign = (ownerId: string | null) =>
    void change({
      tool: 'opportunities.update',
      input: { id: card.id, version: card.version, ownerId },
      done: ownerId === null ? t('opportunities.card.unassigned', { name: card.name }) : t('opportunities.card.assigned', { name: card.name, owner: byId(ownerId)?.name ?? t('shared.person.someone') }),
      after: () => api.cache.invalidate(...OPPORTUNITY_READS),
    });
  const label = ownerName === null ? t('opportunities.card.assign', { name: card.name }) : t('opportunities.card.owner', { name: card.name, owner: ownerName });

  return (
    <Menu onOpenChange={(open) => { if (open) setUsed(true); }}>
      <Tooltip label={ownerName ?? t('opportunities.card.noOwner')}>
        <MenuTrigger asChild>
          <button type="button" className="-me-1 -mt-0.5 inline-flex size-control-sm shrink-0 items-center justify-center rounded-full hover:bg-hover" aria-label={label} data-testid="card-owner">
            {ownerName === null ? (
              <span className="inline-flex size-avatar-22 items-center justify-center rounded-full border border-dashed border-border-strong text-text-muted">
                <Icon icon={UserPlus} size="xs" />
              </span>
            ) : (
              <Avatar name={owner?.name ?? ownerName} size={22} aria-hidden />
            )}
          </button>
        </MenuTrigger>
      </Tooltip>
      {used ? (
        <MenuContent>
          <MenuLabel>{t('records.field.owner')}</MenuLabel>
          {people
            .filter((p) => p.status === 'active')
            .map((p) => (
              <MenuItem key={p.id} onSelect={() => assign(p.id)} disabled={p.id === card.ownerId}>
                <Avatar name={p.name} size={18} aria-hidden />
                {p.id === session.userId ? t('shared.person.you') : p.name}
              </MenuItem>
            ))}
          {card.ownerId ? (
            <>
              <MenuSeparator />
              <MenuItem onSelect={() => assign(null)}>{t('opportunities.card.noOwner')}</MenuItem>
            </>
          ) : null}
        </MenuContent>
      ) : null}
    </Menu>
  );
}
