// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Button, cn, Dialog, DialogContent, FieldRow, Icon, Input, Menu, MenuContent, MenuItem, MenuSeparator, MenuTrigger, Notice, Popover, PopoverContent, PopoverTrigger, Select, SelectContent, SelectItem, SelectTrigger, SelectValue, Skeleton, Tabs, TabsContent, TabsList, TabsTrigger, Tag, Tooltip } from '@mados/ui';
import { CalendarDays, ChartBarBig, ChartColumn, ChartLine, ChartPie, Check, ChevronDown, CircleCheck, Download, Filter, Grid3x3, Hash, ListFilter, MessagesSquare, Plus, Sparkles, Trophy, X } from 'lucide-react';
import { Suspense, useEffect, useMemo, useRef, useState, type ComponentProps, type ReactNode } from 'react';
import type { TemplateCard } from '@mados/shared/templates';
import { useApi, useToolQuery } from '../../api/api-context.tsx';
import type { ToolInput, ToolOutput } from '../../api/tools.generated.ts';
import type { ToolCallError } from '../../api/tools.ts';
import { useApp } from '../../app-context.tsx';
import type { MessageKey } from '../../i18n/translator.ts';
import { mayShow, useMay } from '../../shared/may.tsx';
import { PersonName, PersonPicker } from '../../shared/people.tsx';
import { TemplateFieldControl } from '../../shared/templates/template-field.tsx';
import { useToast } from '../../shell/toasts.tsx';
import { errorOf, ReadState } from '../common.tsx';
import { COMPARES, PRESETS, REPORT_READS, WIDGET_TYPES, type Compare, type Dashboard, type DashboardFigure, type Preset, type WidgetType } from './types.ts';
import { fromTemplate, libraryByModule, widgetInputOf, widgetsOf, type Preset as LibraryPreset, type WidgetInput } from './library.ts';
import { isLive, LIVE_READ_LIST, LIVE_READS, usePrepareLists } from './live-lists.tsx';
import { preloadable, usePrepareOnIntent } from '../../routes/intent.ts';
import { widgetGrid } from '../../routes/screens.ts';
import type { WidgetGrid as Widgets } from './arrange.tsx';
import { DashboardMenu } from './dashboard-menu.tsx';
import { isUnsaved, SaveFirstContext, useEdit, type SaveFirst } from './unsaved.ts';
import { CreateFooter } from '../../shared/create-dialog.tsx';

export interface DashboardState {
  dashboard?: string;
  period?: Preset;
  from?: string;
  to?: string;
  compare?: Compare;
  owner?: string;
  source?: string;
  calendar?: string;
}

export function useDashboardState(): [DashboardState, (next: DashboardState) => void] {
  const [state, setState] = useState<DashboardState>({});
  return [state, (next) => setState((now) => ({ ...now, ...next }))];
}

function lastThirtyDays(): { from: string; to: string } {
  const day = (d: Date) => `${d.getFullYear()}-${String(d.getMonth() + 1).padStart(2, '0')}-${String(d.getDate()).padStart(2, '0')}`;
  const to = new Date();
  const from = new Date(to);
  from.setDate(from.getDate() - 29);
  return { from: day(from), to: day(to) };
}

export interface CompareChoice {
  value: Compare;
  onChange: (next: Compare) => void;
}

export function PeriodSelect({ value, onChange, custom, compare, quiet = false }: { value: Preset; onChange: (p: Preset) => void; custom?: { from?: string | undefined; to?: string | undefined; onChange: (from: string, to: string) => void }; compare?: CompareChoice; quiet?: boolean }) {
  const { t } = useApp();
  const ranged = custom !== undefined && Boolean(custom.from && custom.to);
  const CUSTOM = 'custom';
  return (
    <div className="flex flex-wrap items-center gap-2">
      <Select
        value={ranged ? CUSTOM : value}
        onValueChange={(v) => {
          if (v === CUSTOM) {
            const range = lastThirtyDays();
            custom?.onChange(range.from, range.to);
          } else onChange(v as Preset);
        }}
      >
        <SelectTrigger
          className={quiet ? 'h-control w-auto gap-1 border-transparent bg-transparent px-2 shadow-none hover:bg-hover' : 'w-44'}
          aria-label={t('money.report.period')}
          data-testid="report-period"
        >
          <SelectValue />
        </SelectTrigger>
        <SelectContent>
          {PRESETS.map((p) => (
            <SelectItem key={p} value={p}>
              {t(`money.report.preset.${p}` as MessageKey)}
            </SelectItem>
          ))}
          {custom ? (
            <SelectItem value={CUSTOM} data-testid="period-custom">
              {t('money.report.customRange')}
            </SelectItem>
          ) : null}
        </SelectContent>
      </Select>
      {custom && ranged ? (
        <>
          <Input type="date" className="w-40" aria-label={t('money.report.from')} value={custom.from ?? ''} max={custom.to} onChange={(e) => custom.onChange(e.target.value, custom.to ?? '')} data-testid="filter-from" />
          <Input type="date" className="w-40" aria-label={t('money.report.to')} value={custom.to ?? ''} min={custom.from} onChange={(e) => custom.onChange(custom.from ?? '', e.target.value)} data-testid="filter-to" />
        </>
      ) : null}
      {compare ? <CompareSelect value={compare.value} onChange={compare.onChange} quiet={quiet} /> : null}
    </div>
  );
}

export function CompareSelect({ value, onChange, quiet = false }: CompareChoice & { quiet?: boolean }) {
  const { t } = useApp();
  return (
    <Select value={value} onValueChange={(v) => onChange(v === 'previous-year' ? 'previous-year' : 'previous-period')}>
      <SelectTrigger className={quiet ? 'h-control w-auto gap-1 border-transparent bg-transparent px-2 shadow-none hover:bg-hover' : 'w-52'} aria-label={t('money.report.compareWith')} data-testid="report-compare-to">
        <SelectValue />
      </SelectTrigger>
      <SelectContent>
        {COMPARES.map((c) => (
          <SelectItem key={c} value={c}>
            {t(`money.report.compareTo.${c}` as MessageKey)}
          </SelectItem>
        ))}
      </SelectContent>
    </Select>
  );
}

function rangeOf(from: string, to: string): { from: string; to: string } | null {
  const start = new Date(`${from}T00:00:00`);
  const end = new Date(`${to}T00:00:00`);
  end.setDate(end.getDate() + 1);
  return Number.isNaN(start.getTime()) || Number.isNaN(end.getTime()) || end <= start ? null : { from: start.toISOString(), to: end.toISOString() };
}

function FilterControl({ search, go }: { search: DashboardState; go: (next: DashboardState) => void }) {
  const { t } = useApp();
  const calendars = useToolQuery('calendars.list', {});
  const [source, setSource] = useState(search.source ?? '');
  useEffect(() => setSource(search.source ?? ''), [search.source]);
  const any = Boolean(search.owner || search.source || search.calendar);
  const ALL = 'all';
  const calendarName = calendars.data?.calendars.find((c) => c.id === search.calendar)?.name ?? '';
  const chip = (label: string, value: ReactNode, clear: DashboardState, testId: string) => (
    <Tag removeLabel={t('money.report.removeFilter', { filter: label })} onRemove={() => go(clear)} data-testid={testId}>
      <span className="text-text-muted">{label}:</span> {value}
    </Tag>
  );
  return (
    <>
      <Popover>
        <PopoverTrigger asChild>
          <Button size="sm" variant="ghost" className={cn(any && 'text-text')} data-testid="dashboard-filter">
            <Icon icon={ListFilter} size="sm" />
            {t('money.report.filters')}
          </Button>
        </PopoverTrigger>
        <PopoverContent align="start" className="flex w-72 flex-col gap-3" aria-label={t('money.report.filters')} data-testid="dashboard-filters">
          <div className="flex flex-col gap-1">
            <span id="filter-owner-label" className="text-caption text-text-muted">{t('money.report.owner')}</span>
            <PersonPicker value={search.owner ?? null} onChange={(id) => go({ owner: id ?? '' })} label={t('money.report.owner')} clearable placeholder={t('money.report.anyone')} id="filter-owner" />
          </div>
          <label className="flex flex-col gap-1 text-caption text-text-muted">
            {t('money.report.source')}
            <Input
              value={source}
              placeholder={t('money.report.anySource')}
              onChange={(e) => setSource(e.target.value)}
              onBlur={() => (source.trim() !== (search.source ?? '') ? go({ source: source.trim() }) : undefined)}
              onKeyDown={(e) => (e.key === 'Enter' ? go({ source: source.trim() }) : undefined)}
              data-testid="filter-source"
            />
          </label>
          {calendars.data && calendars.data.calendars.length > 0 ? (
            <label className="flex flex-col gap-1 text-caption text-text-muted">
              {t('money.report.calendar')}
              <Select value={search.calendar ?? ALL} onValueChange={(v) => go({ calendar: v === ALL ? '' : v })}>
                <SelectTrigger aria-label={t('money.report.calendar')} data-testid="filter-calendar">
                  <SelectValue />
                </SelectTrigger>
                <SelectContent>
                  <SelectItem value={ALL}>{t('money.report.anyCalendar')}</SelectItem>
                  {calendars.data.calendars.map((c) => (
                    <SelectItem key={c.id} value={c.id}>
                      {c.name}
                    </SelectItem>
                  ))}
                </SelectContent>
              </Select>
            </label>
          ) : null}
          {any ? (
            <Button
              size="sm"
              variant="ghost"
              className="self-start"
              onClick={() => {
                setSource('');
                go({ owner: '', source: '', calendar: '' });
              }}
              data-testid="filters-clear"
            >
              {t('money.report.clearFilters')}
            </Button>
          ) : null}
        </PopoverContent>
      </Popover>
      {search.owner ? chip(t('money.report.owner'), <PersonName userId={search.owner} />, { owner: '' }, 'filter-chip-owner') : null}
      {search.source ? chip(t('money.report.source'), search.source, { source: '' }, 'filter-chip-source') : null}
      {search.calendar ? chip(t('money.report.calendar'), calendarName, { calendar: '' }, 'filter-chip-calendar') : null}
    </>
  );
}

const { View: Library, prepare: prepareTemplate } = preloadable(async () => (await import('../../shared/templates/template-library.tsx')).TemplateLibrary);

function DashboardLibrary(props: ComponentProps<typeof Library>) {
  return (
    <Suspense fallback={null}>
      <Library {...props} />
    </Suspense>
  );
}

const waitingForFigures = (
  <div className="grid grid-cols-2 gap-3 md:grid-cols-4" aria-busy="true">
    {Array.from({ length: 4 }, (_, i) => (
      <Skeleton key={i} className="h-24 w-full" />
    ))}
  </div>
);

function WidgetGrid(props: ComponentProps<typeof Widgets>) {
  // When the figures arrive first, show them as soon as the chart module finishes loading.
  const [Grid, setGrid] = useState(widgetGrid.current);
  useEffect(() => {
    if (Grid) return;
    void widgetGrid.read().then((view) => setGrid(() => view), (error: unknown) => setGrid(() => { throw error; }));
  }, [Grid]);
  return Grid ? <Suspense fallback={waitingForFigures}><Grid {...props} /></Suspense> : waitingForFigures;
}

const UNSAVED = 'unsaved';

export function DashboardPart({ state, onChange, withPeriod, canCreate, canSummarize }: { state: DashboardState; onChange: (next: DashboardState) => void; withPeriod: boolean; canCreate: boolean; canSummarize: boolean }) {
  const search = state;
  const go = onChange;
  const period = state.period ?? 'last-30-days';
  const dashboardId = state.dashboard || null;
  const onOpen = (id: string) => onChange({ dashboard: id });
  const { t } = useApp();
  const api = useApi();
  const toast = useToast();
  const [creating, setCreating] = useState(false);
  const templateIntent = usePrepareOnIntent(prepareTemplate);
  const [adding, setAdding] = useState(false);
  const list = useToolQuery('dashboards.list', {});
  const none = list.data?.dashboards.length === 0;
  const range = search.from && search.to ? rangeOf(search.from, search.to) : null;
  const asked: ToolInput<'dashboards.get'>['period'] = range ?? { preset: period };
  const quick = { ...(search.owner ? { ownerId: search.owner } : {}), ...(search.source ? { source: search.source } : {}), ...(search.calendar ? { calendarId: search.calendar } : {}) };
  const compareTo = search.compare ?? 'previous-period';
  const view = { period: asked, ...(compareTo === 'previous-year' ? { compareTo } : {}), ...(Object.keys(quick).length ? { quick } : {}) };
  const open = useToolQuery('dashboards.get', none ? null : { ...(dashboardId ? { id: dashboardId } : {}), ...view });
  const chosen = none ? null : dashboardId || open.data?.dashboard?.id || null;

  const readable = useReadable(none);
  const library = useToolQuery('dashboard-templates.list', none ? {} : null);
  const template = readable ? (library.data?.builtIns.find((b) => b.widgets.some((w) => w.metric !== undefined && readable.has(w.metric))) ?? null) : null;
  const widgets = useMemo(() => template && readable ? fromTemplate(template.widgets, readable) : null, [template, readable]);
  const drawn = useToolQuery('dashboards.preview', none && widgets ? { widgets, ...view } : null);
  usePrepareLists(none && !drawn.data && !drawn.error ? widgets : null);
  const unsaved: Dashboard | null =
    none && template && drawn.data
      ? {
          id: UNSAVED,
          name: template.name,
          version: 0,
          ownerId: null,
          widgets: drawn.data.widgets,
          access: canCreate ? 'owner' : 'view',
          shares: [],
          wholeSubAccount: null,
          theme: { accent: '', font: '', fromBrand: true },
          embeds: { passIdentity: false, hosts: [] },
        }
      : null;
  const current = none ? unsaved : (open.data?.dashboard ?? null);
  const shownGrid = useRef<{ dashboard: Dashboard; figures: readonly DashboardFigure[]; view: string } | null>(null);

  const saving = useRef<Promise<Dashboard> | null>(null);
  useEffect(() => {
    if (!none) saving.current = null;
  }, [none]);
  const saveFirst: SaveFirst = async (edit) => {
    if (!unsaved || !widgets) return null;
    saving.current ??= api.change('dashboards.create', { name: unsaved.name, widgets }).then(
      ({ data }) => data,
      (caught: unknown) => {
        saving.current = null;
        throw caught;
      },
    );
    let saved: Dashboard;
    try {
      saved = await saving.current;
    } catch (caught) {
      toast({ message: errorOf(caught).message, tone: 'danger' });
      return null;
    }
    try {
      return await edit(saved);
    } finally {
      api.cache.invalidate(...REPORT_READS);
      onOpen(saved.id);
    }
  };
  const shown = list.data && list.data.dashboards.length > 0 ? list.data.dashboards : unsaved ? [{ id: UNSAVED, name: unsaved.name }] : [];
  const shownId = unsaved ? UNSAVED : (chosen ?? '');
  const shownName = shown.find((d) => d.id === shownId)?.name ?? '';
  const filtering = useRef(false);
  if (shown.length > 0) filtering.current = true;

  const summaryKey = JSON.stringify([chosen, current?.version ?? null, view]);
  const madeFor: SummaryFor = { key: summaryKey, dashboardId: chosen ?? '', version: current?.version ?? null, name: shownName, preset: range ? null : period, from: range ? (search.from ?? null) : null, to: range ? (search.to ?? null) : null, compareTo, quick };
  const [summary, setSummary] = useState<{ made: SummaryFor; late: boolean; data: ToolOutput<'dashboards.summarize'> } | null>(null);
  const [summarizing, setSummarizing] = useState<SummaryFor | null>(null);
  const onScreen = useRef(summaryKey);
  useEffect(() => {
    onScreen.current = summaryKey;
  }, [summaryKey]);
  const shownSummary = summary !== null && (summary.made.key === summaryKey || summary.late) ? summary : null;
  const writing = shownSummary === null ? summarizing : null;
  const panelFor = shownSummary?.made ?? writing;
  const otherView = panelFor !== null && panelFor.key !== summaryKey ? panelFor : null;
  const summarize = async () => {
    if (!chosen || summarizing !== null) return;
    const made = madeFor;
    setSummarizing(made);
    setSummary((now) => (now !== null && now.late && now.made.key !== made.key ? null : now));
    try {
      const { data } = await api.change('dashboards.summarize', { id: chosen, ...view });
      setSummary({ made, late: onScreen.current !== made.key, data });
    } catch (caught) {
      toast({ message: errorOf(caught).message, tone: 'danger' });
    } finally {
      setSummarizing(null);
    }
  };

  const exportAs = async (format: 'pdf' | 'csv') => {
    if (!chosen) return;
    try {
      const { data } = await api.change('reports.export', { format, dashboardId: chosen, period: asked });
      const link = await api.call('records.files.link', { fileId: data.fileId });
      window.open(link.url, '_blank', 'noopener');
      toast({ message: t('money.report.exported') });
    } catch (caught) {
      toast({ message: errorOf(caught).message, tone: 'danger' });
    }
  };

  return (
    <SaveFirstContext.Provider value={unsaved ? saveFirst : null}>
      <div className="flex flex-col gap-3">
        <div className="flex flex-wrap items-center gap-1" role="toolbar" aria-label={t('money.report.dashboards')}>
          {shown.length > 0 ? (
            <Menu>
              <MenuTrigger asChild>
                <button type="button" className="-ms-2 inline-flex h-control min-w-0 max-w-full items-center gap-1 rounded-sm px-2 text-heading text-text transition-colors hover:bg-hover" data-testid="dashboard-select">
                  <span className="truncate">{shownName}</span>
                  <Icon icon={ChevronDown} size="sm" className="shrink-0 text-text-muted" />
                </button>
              </MenuTrigger>
              <MenuContent align="start" className="min-w-56">
                {shown.map((d) => (
                  <MenuItem key={d.id} onSelect={() => (d.id === UNSAVED ? undefined : onOpen(d.id))} aria-current={d.id === shownId ? 'true' : undefined}>
                    <Icon icon={Check} size="sm" className={cn(d.id === shownId ? 'text-text' : 'invisible')} />
                    <span className="truncate">{d.name}</span>
                  </MenuItem>
                ))}
                {canCreate ? (
                  <>
                    <MenuSeparator />
                    <MenuItem {...templateIntent} onSelect={() => setCreating(true)} data-testid="new-dashboard-item">
                      <Icon icon={Plus} size="sm" />
                      {t('money.report.newDashboard')}
                    </MenuItem>
                  </>
                ) : null}
              </MenuContent>
            </Menu>
          ) : null}
          {canCreate && shown.length > 0 ? (
            <Tooltip label={t('money.report.newDashboard')}>
              <Button size="icon-sm" variant="ghost" aria-label={t('money.report.newDashboard')} {...templateIntent} onClick={() => setCreating(true)} data-testid="new-dashboard">
                <Icon icon={Plus} size="sm" />
              </Button>
            </Tooltip>
          ) : null}
          {withPeriod ? (
            <PeriodSelect quiet value={period} onChange={(p) => go({ period: p, from: '', to: '' })} custom={{ from: search.from, to: search.to, onChange: (from, to) => go({ from, to }) }} compare={{ value: compareTo, onChange: (c) => go({ compare: c }) }} />
          ) : null}
          {filtering.current ? <FilterControl search={search} go={go} /> : null}
          <span className="flex flex-wrap items-center gap-1 sm:ms-auto">
            {current && current.access !== 'view' ? (
              <Button size="sm" variant="ghost" onClick={() => setAdding(true)} data-testid="add-widget">
                <Icon icon={Plus} size="sm" />
                {t('money.report.addWidget')}
              </Button>
            ) : null}
            {chosen && canSummarize ? (
              <Tooltip label={t('money.report.summarizeHint')}>
                <Button size="sm" variant="ghost" disabled={summarizing !== null} onClick={() => void summarize()} data-testid="summarize">
                  <Icon icon={Sparkles} size="sm" />
                  {t('money.report.summarize')}
                </Button>
              </Tooltip>
            ) : null}
            {chosen ? (
              <Menu>
                <MenuTrigger asChild>
                  <Button size="sm" variant="ghost" data-testid="export">
                    <Icon icon={Download} size="sm" />
                    {t('money.report.export')}
                  </Button>
                </MenuTrigger>
                <MenuContent>
                  <MenuItem onSelect={() => void exportAs('pdf')}>{t('money.report.exportPdf')}</MenuItem>
                  <MenuItem onSelect={() => void exportAs('csv')}>{t('money.report.exportCsv')}</MenuItem>
                </MenuContent>
              </Menu>
            ) : null}
            {current ? <DashboardMenu dashboard={current} isDefault={list.data?.dashboards.find((d) => d.id === current.id)?.isDefault === true} onDeleted={() => onOpen('')} /> : null}
          </span>
        </div>
        {panelFor ? (
          <DashboardSummary
            summary={shownSummary?.data ?? null}
            madeFor={otherView}
            edited={otherView !== null && otherView.dashboardId === chosen && otherView.version !== null && current !== null && otherView.version !== current.version}
            onClose={() => setSummary(null)}
          />
        ) : null}
        <ReadState
          query={list}
          empty={(d) => d.dashboards.length === 0 && readable !== null && template === null}
          icon={ChartColumn}
          emptyTitle={t('money.report.empty')}
          emptyAction={
            canCreate ? (
              <Button size="sm" variant="primary" {...templateIntent} onClick={() => setCreating(true)} data-testid="new-dashboard">
                <Icon icon={Plus} size="sm" />
                {t('money.report.newDashboard')}
              </Button>
            ) : null
          }
          testId="dashboards"
        >
          {() => {
            const figures = none ? drawn : open;
            const viewKey = JSON.stringify(view);
            if (figures.error) shownGrid.current = null;
            else if (current && figures.data) shownGrid.current = { dashboard: current, figures: figures.data.figures, view: viewKey };
            const held = shownGrid.current;
            if (!current && held?.view === viewKey && (isUnsaved(held.dashboard) || (!none && held.dashboard.id === dashboardId))) {
              return <WidgetGrid dashboard={held.dashboard} figures={held.figures} period={asked} />;
            }
            return figures.error && !figures.data ? (
              <Notice tone="danger" title={t('money.readError')} description={figures.error.message} action={<Button size="sm" onClick={() => void figures.refresh()}>{t('records.retry')}</Button>} />
            ) : !current || !figures.data ? (
              waitingForFigures
            ) : (
              <WidgetGrid dashboard={current} figures={figures.data.figures} period={asked} />
            );
          }}
        </ReadState>
        <NewDashboardDialog open={creating} onClose={() => setCreating(false)} onMade={onOpen} />
        {current ? <AddWidgetDialog open={adding} dashboard={current} onClose={() => setAdding(false)} /> : null}
      </div>
    </SaveFirstContext.Provider>
  );
}

interface SummaryFor {
  key: string;
  dashboardId: string;
  version: number | null;
  name: string;
  preset: Preset | null;
  from: string | null;
  to: string | null;
  compareTo: Compare;
  quick: { ownerId?: string; source?: string; calendarId?: string };
}

function MadeFor({ made, edited }: { made: SummaryFor; edited: boolean }) {
  const { t, format } = useApp();
  const calendars = useToolQuery('calendars.list', made.quick.calendarId ? {} : null);
  const calendarName = calendars.data?.calendars.find((c) => c.id === made.quick.calendarId)?.name ?? '';
  const day = (value: string | null) => {
    const at = new Date(`${value ?? ''}T00:00:00`);
    return Number.isNaN(at.getTime()) ? (value ?? '') : format.date(at);
  };
  const chip = (label: string, value: ReactNode) => (
    <>
      {label}: {value}
    </>
  );
  const parts: ReactNode[] = [
    t('money.report.summary.forDashboard', { name: made.name }),
    made.preset ? t(`money.report.preset.${made.preset}` as MessageKey) : t('money.report.summary.range', { from: day(made.from), to: day(made.to) }),
    ...(made.compareTo === 'previous-year' ? [t('money.report.compareTo.previous-year')] : []),
    ...(made.quick.ownerId ? [chip(t('money.report.owner'), <PersonName userId={made.quick.ownerId} />)] : []),
    ...(made.quick.source ? [chip(t('money.report.source'), made.quick.source)] : []),
    ...(made.quick.calendarId ? [chip(t('money.report.calendar'), calendarName)] : []),
    ...(edited ? [t('money.report.summary.beforeEdit')] : []),
  ];
  return (
    <p className="text-small text-text-muted" data-testid="dashboard-summary-for">
      {t('money.report.summary.madeFor')}{' '}
      {parts.map((part, i) => (
        <span key={i}>
          {i > 0 ? t('money.report.summary.separator') : null}
          {part}
        </span>
      ))}
    </p>
  );
}

function DashboardSummary({ summary, madeFor, edited, onClose }: { summary: ToolOutput<'dashboards.summarize'> | null; madeFor: SummaryFor | null; edited: boolean; onClose: () => void }) {
  const { t, format } = useApp();
  const part = (title: MessageKey, lines: readonly string[], testId: string) =>
    lines.length ? (
      <div className="flex flex-col gap-1" data-testid={testId}>
        <span className="text-small-medium text-text">{t(title)}</span>
        <ul className="flex list-disc flex-col gap-1 ps-5 text-body text-text-secondary">
          {lines.map((line, i) => (
            <li key={i}>{line}</li>
          ))}
        </ul>
      </div>
    ) : null;
  return (
    <section className="flex flex-col gap-3 rounded-lg border border-border bg-surface p-4" aria-busy={summary === null} aria-live="polite" data-testid="dashboard-summary">
      <div className="flex items-center justify-between gap-2">
        <span className="flex items-center gap-2 text-body-medium text-text-accent">
          <Icon icon={Sparkles} size="sm" />
          {t('money.report.summary.title')}
        </span>
        {summary ? (
          <Button size="icon-sm" variant="ghost" aria-label={t('money.report.summary.close')} onClick={onClose} data-testid="dashboard-summary-close">
            <Icon icon={X} size="sm" />
          </Button>
        ) : null}
      </div>
      {madeFor ? <MadeFor made={madeFor} edited={edited} /> : null}
      {summary ? (
        <>
          <p className="whitespace-pre-wrap text-body text-text" data-testid="dashboard-summary-text">
            {summary.summary}
          </p>
          <div className="grid gap-3 md:grid-cols-2">
            {part('money.report.summary.up', summary.wentUp, 'dashboard-summary-up')}
            {part('money.report.summary.down', summary.wentDown, 'dashboard-summary-down')}
            {part('money.report.summary.standsOut', summary.standsOut, 'dashboard-summary-stands-out')}
            {part('money.report.summary.next', summary.nextSteps, 'dashboard-summary-next')}
          </div>
          <p className="text-small text-text-muted" data-testid="dashboard-summary-from">
            {t('money.report.summary.from', { count: format.number(summary.figures.summed) })}
            {summary.figures.leftOut ? `, ${t('money.report.summary.leftOut', { count: format.number(summary.figures.leftOut) })}` : ''}
          </p>
        </>
      ) : (
        <div className="flex flex-col gap-2">
          <p className="text-small text-text-muted">{t('money.report.summary.writing')}</p>
          <Skeleton className="h-4 w-full" />
          <Skeleton className="h-4 w-2/3" />
        </div>
      )}
    </section>
  );
}

function useReadable(on = true): ReadonlySet<string> | null {
  const metrics = useToolQuery('metrics.list', on ? {} : null);
  return useMemo(() => metrics.data ? new Set(metrics.data.metrics.map((m) => m.key)) : null, [metrics.data]);
}

function NewDashboardDialog({ open, onClose, onMade }: { open: boolean; onClose: () => void; onMade: (id: string) => void }) {
  const { t } = useApp();
  const api = useApi();
  const readable = useReadable(open);
  const library = useToolQuery('dashboard-templates.list', open ? {} : null);
  const [name, setName] = useState('');
  const [template, setTemplate] = useState<TemplateCard | null>(null);
  const [error, setError] = useState<ToolCallError | null>(null);
  const named = name.trim() || (template?.name ?? '');
  const widgetsOfTemplate = (card: TemplateCard): WidgetInput[] | null => {
    const builtIn = library.data?.builtIns.find((b) => b.id === card.id);
    if (builtIn) return builtIn.widgets;
    const saved = library.data?.templates.find((x) => x.id === card.id);
    return saved ? saved.widgets.map(widgetInputOf) : null;
  };
  const make = async () => {
    setError(null);
    try {
      const chosen = template ? widgetsOfTemplate(template) : [];
      if (chosen === null || (template && !readable)) return;
      const widgets = template && readable ? fromTemplate(chosen, readable) : [];
      const { data } = await api.change('dashboards.create', { name: named, widgets });
      api.cache.invalidate(...REPORT_READS);
      setName('');
      setTemplate(null);
      onClose();
      onMade(data.id);
    } catch (caught) {
      setError(errorOf(caught));
    }
  };
  return (
    <Dialog open={open} onOpenChange={(next) => (next ? null : onClose())}>
      <DialogContent title={t('money.report.newDashboard')} closeLabel={t('shell.close')} data-testid="dashboard-dialog">
        <form
          className="flex flex-col gap-3"
          onSubmit={(e) => {
            e.preventDefault();
            void make();
          }}
        >
          {error ? <Notice tone="danger" title={t('money.report.refused')} description={error.message} /> : null}
          <FieldRow label={t('money.report.startFrom')} htmlFor="dashboard-template">
            <TemplateFieldControl
              Library={DashboardLibrary}
              id="dashboard-template"
              type="dashboard"
              value={template}
              onChange={setTemplate}
              clearable
              placeholder={t('money.report.template.blank')}
              testId="dashboard-template"
            />
          </FieldRow>
          <FieldRow label={t('money.report.name')} htmlFor="dashboard-name">
            <Input id="dashboard-name" autoFocus value={name} placeholder={named} onChange={(e) => setName(e.target.value)} data-testid="dashboard-name" />
          </FieldRow>
          <CreateFooter onCancel={onClose} action={t('money.report.create')} disabled={!named || (template !== null && (!readable || !library.data))} testId="dashboard-create" />
        </form>
      </DialogContent>
    </Dialog>
  );
}

const NONE = 'none';
const WIDTHS: Record<WidgetType, number> = { number: 3, line: 6, bar: 6, pie: 4, funnel: 6, table: 6, heatmap: 12, heading: 12, text: 6, image: 4, embed: 6, 'upcoming-bookings': 4, 'unread-conversations': 4, 'my-tasks': 4 };

const KIND_ICON: Record<LibraryPreset['type'], typeof ChartColumn> = { number: Hash, line: ChartLine, bar: ChartBarBig, pie: ChartPie, funnel: Filter, table: Trophy, heatmap: Grid3x3, 'upcoming-bookings': CalendarDays, 'unread-conversations': MessagesSquare, 'my-tasks': CircleCheck };

function AddWidgetDialog({ open, dashboard, onClose }: { open: boolean; dashboard: Dashboard; onClose: () => void }) {
  const { t } = useApp();
  const api = useApi();
  const metrics = useToolQuery('metrics.list', open ? {} : null);
  const readable = new Set((metrics.data?.metrics ?? []).map((m) => m.key));
  const { may: mayRead, probe } = useMay(LIVE_READ_LIST);
  const offered = (p: LibraryPreset) => (isLive(p.type) ? mayShow(mayRead, LIVE_READS[p.type]) : p.metric !== undefined && readable.has(p.metric));
  const [tab, setTab] = useState<'library' | 'custom'>('library');
  const [type, setType] = useState<WidgetType>('number');
  const [metric, setMetric] = useState('');
  const [breakdown, setBreakdown] = useState(NONE);
  const [second, setSecond] = useState(NONE);
  const [title, setTitle] = useState('');
  const [text, setText] = useState('');
  const [error, setError] = useState<ToolCallError | null>(null);
  const spec = metrics.data?.metrics.find((m) => m.key === metric);
  const needsMetric = type !== 'heading' && type !== 'text';
  const twoWays = type === 'bar' || type === 'heatmap';
  const edit = useEdit(dashboard);
  const save = async (widget: ToolInput<'dashboards.widgets.add'>['widget']) => {
    setError(null);
    try {
      const added = await edit(async (saved) => (await api.change('dashboards.widgets.add', { dashboardId: saved.id, version: saved.version, widget })).data);
      if (!added) return;
      api.cache.update<ToolOutput<'dashboards.get'>>('dashboards.get', current =>
        current.dashboard !== null && current.dashboard.id === added.id && current.dashboard.version < added.version
          ? { ...current, dashboard: { ...added, access: current.dashboard.access } }
          : current,
      );
      api.cache.invalidate(...REPORT_READS);
      onClose();
    } catch (caught) {
      setError(errorOf(caught));
    }
  };
  const add = () =>
    save({
      type,
      ...(title.trim() ? { title: title.trim() } : {}),
      ...(needsMetric ? { metric, compare: type === 'number' || type === 'line' } : { text: text.trim() || title.trim() }),
      ...(needsMetric && breakdown !== NONE ? { breakdowns: twoWays && second !== NONE && second !== breakdown ? [breakdown, second] : [breakdown] } : {}),
      layout: { x: 0, y: 1000, w: WIDTHS[type], h: type === 'number' ? 3 : type === 'heatmap' ? 5 : 4 },
    });
  const addPreset = (preset: LibraryPreset) => {
    const [widget] = widgetsOf([preset], readable, t);
    if (widget) void save({ ...widget, layout: { x: 0, y: 1000, w: preset.w, h: widget.layout?.h ?? 4 } });
  };
  const breakdownSelect = (id: string, value: string, onChange: (v: string) => void, label: string) => (
    <FieldRow label={label} htmlFor={id}>
      <Select value={value} onValueChange={onChange}>
        <SelectTrigger id={id}>
          <SelectValue />
        </SelectTrigger>
        <SelectContent>
          <SelectItem value={NONE}>{t('money.report.noBreakdown')}</SelectItem>
          {(spec?.breakdowns ?? []).map((b) => (
            <SelectItem key={b} value={b}>
              {spec?.breakdownNames[b] ?? b}
            </SelectItem>
          ))}
        </SelectContent>
      </Select>
    </FieldRow>
  );
  return (
    <Dialog open={open} onOpenChange={(next) => (next ? null : onClose())}>
      <DialogContent title={t('money.report.addWidget')} closeLabel={t('shell.close')} data-testid="widget-dialog" className="sm:max-w-2xl">
        {probe}
        {error ? <Notice tone="danger" title={t('money.report.refused')} description={error.message} /> : null}
        <Tabs value={tab} onValueChange={(v) => setTab(v as 'library' | 'custom')}>
          <TabsList aria-label={t('money.report.addWidget')}>
            <TabsTrigger value="library" data-testid="widget-library-tab">
              {t('money.report.library')}
            </TabsTrigger>
            <TabsTrigger value="custom" data-testid="widget-custom-tab">
              {t('money.report.custom')}
            </TabsTrigger>
          </TabsList>
          <TabsContent value="library" className="max-h-96 overflow-y-auto pt-3" data-testid="widget-library">
            <div className="flex flex-col gap-4">
              {libraryByModule().map(({ module, presets }) => {
                const shown = presets.filter(offered);
                if (shown.length === 0) return null;
                return (
                  <section key={module} className="flex flex-col gap-2">
                    <h3 className="text-caption-medium text-text-muted">{t(`money.report.template.${module}` as MessageKey)}</h3>
                    <div className="grid grid-cols-1 gap-2 sm:grid-cols-2">
                      {shown.map((preset) => (
                        <button
                          key={preset.id}
                          type="button"
                          onClick={() => addPreset(preset)}
                          className="flex items-center gap-3 rounded-md border border-border bg-surface p-2.5 text-start hover:bg-hover focus-visible:outline-2 focus-visible:outline-accent"
                          data-testid={`preset-${module}-${preset.id}`}
                        >
                          <span className="flex size-8 shrink-0 items-center justify-center rounded-md bg-accent-soft text-text-accent">
                            <Icon icon={KIND_ICON[preset.type]} size="sm" />
                          </span>
                          <span className="min-w-0 truncate text-body-medium text-text">{t(preset.title)}</span>
                        </button>
                      ))}
                    </div>
                  </section>
                );
              })}
            </div>
          </TabsContent>
          <TabsContent value="custom" className="pt-3">
            <div className="flex flex-col gap-3">
              <FieldRow label={t('money.report.widgetType')} htmlFor="widget-type">
                <Select value={type} onValueChange={(v) => setType(v as WidgetType)}>
                  <SelectTrigger id="widget-type">
                    <SelectValue />
                  </SelectTrigger>
                  <SelectContent>
                    {WIDGET_TYPES.map((w) => (
                      <SelectItem key={w} value={w}>
                        {t(`money.report.widget.${w}` as MessageKey)}
                      </SelectItem>
                    ))}
                  </SelectContent>
                </Select>
              </FieldRow>
              {needsMetric ? (
                <>
                  <FieldRow label={t('money.report.metric')} htmlFor="widget-metric">
                    <Select value={metric} onValueChange={(v) => (setMetric(v), setBreakdown(NONE), setSecond(NONE))}>
                      <SelectTrigger id="widget-metric" data-testid="widget-metric">
                        <SelectValue placeholder={t('money.report.chooseMetric')} />
                      </SelectTrigger>
                      <SelectContent>
                        {(metrics.data?.metrics ?? []).map((m) => (
                          <SelectItem key={m.key} value={m.key}>
                            {m.name}
                          </SelectItem>
                        ))}
                      </SelectContent>
                    </Select>
                  </FieldRow>
                  {spec && spec.breakdowns.length > 0 && type !== 'number' && type !== 'line' ? breakdownSelect('widget-breakdown', breakdown, setBreakdown, t('money.report.breakdown')) : null}
                  {spec && twoWays && breakdown !== NONE && spec.breakdowns.length > 1 ? breakdownSelect('widget-breakdown-2', second, setSecond, t(type === 'heatmap' ? 'money.report.columns' : 'money.report.stackBy')) : null}
                </>
              ) : (
                <FieldRow label={t('money.report.text')} htmlFor="widget-text">
                  <Input id="widget-text" value={text} onChange={(e) => setText(e.target.value)} />
                </FieldRow>
              )}
              <FieldRow label={t('money.report.title')} htmlFor="widget-title">
                <Input id="widget-title" value={title} onChange={(e) => setTitle(e.target.value)} />
              </FieldRow>
              <div className="flex justify-end gap-2">
                <Button variant="ghost" onClick={onClose}>
                  {t('records.cancel')}
                </Button>
                <Button variant="primary" disabled={needsMetric ? !metric : !(text.trim() || title.trim())} onClick={() => void add()} data-testid="widget-add">
                  {t('money.report.add')}
                </Button>
              </div>
            </div>
          </TabsContent>
        </Tabs>
      </DialogContent>
    </Dialog>
  );
}
