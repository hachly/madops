// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Button, Card, Checkbox, Icon, Input, Notice, Popover, PopoverContent, PopoverTrigger, Select, SelectContent, SelectItem, SelectTrigger, SelectValue, Skeleton, Stat, cn } from '@mados/ui';
import { ArrowRight, BarChart3, Check, ChevronDown, ChevronUp, Circle, CircleCheck, LayoutList, MessageSquareReply, PanelsTopLeft, QrCode, Send, Star, Store, Users, Video } from 'lucide-react';
import { useState, type CSSProperties, type ReactNode } from 'react';
import { today as todayIn } from '../i18n/format.ts';
import { ZoneNote } from '../shared/date-input.tsx';
import { useToolQuery } from '../api/api-context.tsx';
import type { ToolInput, ToolOutput } from '../api/tools.generated.ts';
import type { ToolCallError } from '../api/tools.ts';
import { useAct } from '../money/common.tsx';
import { useApp } from '../app-context.tsx';
import type { MessageKey } from '../i18n/translator.ts';
import { addDays, useZone } from '../marketing/common.tsx';
import { SeriesColumns, changeOf, periodInput, useFigureText, useMetrics, type MetricResult } from '../marketing/figures.tsx';
import { AskDialog } from './ask-dialog.tsx';
import { CompetitorList, useListings } from './listings.tsx';
import { SectionCard, SubHeader, TabButton, TabPage, Teaching } from './parts.tsx';
import type { ReputationSearch, ReputationTab } from './search.ts';
import { useWholeList } from '../shared/pages.tsx';

type Section = ToolOutput<'reputation.layout.get'>['sections'][number];
const SECTIONS: readonly Section[] = ['reviews', 'responses', 'requests', 'video-testimonials', 'review-widgets', 'qr-scans', 'listings'];
const SECTION_LABEL = { 'reviews': 'reputation.overview.section.reviews', 'responses': 'reputation.overview.section.responses', 'requests': 'reputation.overview.section.requests', 'video-testimonials': 'reputation.overview.section.video-testimonials', 'review-widgets': 'reputation.overview.section.review-widgets', 'qr-scans': 'reputation.overview.section.qr-scans', 'listings': 'reputation.overview.section.listings' } as const satisfies Record<Section, MessageKey>;

type View = 'stats' | 'competitors';

export function OverviewTab() {
  const { t } = useApp();
  const [view, setView] = useState<View>('stats');
  const [asking, setAsking] = useState(false);
  const compared = useToolQuery('reputation.competitors.list', {}).data;
  const comparing = compared !== undefined && (compared.available || compared.competitors.length > 0);
  return (
    <div className="flex flex-col" data-testid="reputation-overview-tab">
      <SubHeader
        title={t('reputation.tab.overview')}
        label={t('reputation.tab.overview')}
        tabs={[
          { id: 'stats', label: t('reputation.overview.myStats') },
          ...(comparing ? [{ id: 'competitors' as const, label: t('reputation.overview.competitors') }] : []),
        ]}
        current={comparing ? view : 'stats'}
        onTab={setView}
        action={
          <Button size="sm" variant="primary" onClick={() => setAsking(true)} data-testid="overview-ask">
            {t('reputation.ask')}
          </Button>
        }
      />
      {view === 'stats' || !comparing ? <MyStats onAsk={() => setAsking(true)} /> : <CompetitorAnalysis />}
      <AskDialog open={asking} onClose={() => setAsking(false)} />
    </div>
  );
}

interface Filters {
  sourceId: string | null;
  from: string;
  to: string;
}

function MyStats({ onAsk }: { onAsk: () => void }) {
  const zone = useZone();
  const today = todayIn(zone);
  const [filters, setFilters] = useState<Filters>({ sourceId: null, from: addDays(today, -29), to: today });
  const layout = useLayout();
  const period = periodInput({ from: filters.from, to: filters.to }, zone);
  const overview = useToolQuery('reputation.overview.get', period && 'from' in period ? { from: period.from, to: period.to } : {});
  return (
    <TabPage testId="reputation-overview" className="gap-6">
      <FilterRow filters={filters} setFilters={setFilters} layout={layout} />
      {layout.ready && !layout.skipped ? <GetStarted onAsk={onAsk} overview={overview.data} onSkip={() => void layout.save({ getStartedSkipped: true })} /> : null}
      {layout.order
        .filter((s) => !layout.hidden.includes(s))
        .map((section) => (
          <OverviewSection key={section} section={section} filters={filters} overview={overview.data} onAsk={onAsk} />
        ))}
    </TabPage>
  );
}

function useLayout(): { ready: boolean; order: Section[]; hidden: Section[]; skipped: boolean; save: (change: ToolInput<'reputation.layout.set'>) => Promise<unknown> } {
  const { t } = useApp();
  const act = useAct();
  const mine = useToolQuery('reputation.layout.get', {});
  const saved = mine.data?.sections ?? [];
  return {
    ready: mine.data !== undefined || mine.error !== null,
    order: [...saved, ...SECTIONS.filter((s) => !saved.includes(s))],
    hidden: mine.data?.hidden ?? [],
    skipped: mine.data?.getStartedSkipped ?? false,
    save: (change) => act({ tool: 'reputation.layout.set', input: change, done: () => (change.getStartedSkipped ? t('reputation.start.skipped') : t('reputation.overview.layoutSaved')), refresh: ['reputation.layout.get'] }),
  };
}

function FilterRow({ filters, setFilters, layout }: { filters: Filters; setFilters: (f: Filters) => void; layout: ReturnType<typeof useLayout> }) {
  const zone = useZone();
  const { t } = useApp();
  const sources = useToolQuery('review-sources.list', {});
  return (
    <div className="flex flex-wrap items-center gap-2" role="toolbar" aria-label={t('marketing.filters')}>
      <Select value={filters.sourceId ?? 'all'} onValueChange={(v) => setFilters({ ...filters, sourceId: v === 'all' ? null : v })}>
        <SelectTrigger className="w-64 max-md:w-full" aria-label={t('reputation.overview.sources')} data-testid="overview-source">
          <SelectValue />
        </SelectTrigger>
        <SelectContent>
          <SelectItem value="all">{t('reputation.overview.allSources')}</SelectItem>
          {(sources.data?.sources ?? [])
            .filter((s) => s.status !== 'disconnected')
            .map((s) => (
              <SelectItem key={s.id} value={s.id}>
                {s.siteLabel} · {s.name}
              </SelectItem>
            ))}
        </SelectContent>
      </Select>
      <div className="ms-auto flex flex-wrap items-center gap-2">
        <SectionsChooser layout={layout} />
        <div className="flex items-center" role="group" aria-label={t('reputation.overview.days')}>
          <Input className="w-44 rounded-e-none" type="date" aria-label={t('marketing.figures.from')} value={filters.from} max={filters.to} onChange={(e) => e.target.value && setFilters({ ...filters, from: e.target.value })} data-testid="overview-from" />
          <Input className="-ms-px w-44 rounded-s-none" type="date" aria-label={t('marketing.figures.to')} value={filters.to} min={filters.from} onChange={(e) => e.target.value && setFilters({ ...filters, to: e.target.value })} data-testid="overview-to" />
        </div>
        <ZoneNote zone={zone} />
      </div>
    </div>
  );
}

function SectionsChooser({ layout }: { layout: ReturnType<typeof useLayout> }) {
  const { t } = useApp();
  const [open, setOpen] = useState(false);
  const [order, setOrder] = useState<Section[]>(layout.order);
  const [hidden, setHidden] = useState<Section[]>(layout.hidden);
  const move = (i: number, by: number) => {
    const next = [...order];
    const [item] = next.splice(i, 1);
    if (item) next.splice(i + by, 0, item);
    setOrder(next);
  };
  return (
    <Popover
      open={open}
      onOpenChange={(o) => {
        setOpen(o);
        if (o) {
          setOrder(layout.order);
          setHidden(layout.hidden);
        }
      }}
    >
      <PopoverTrigger asChild>
        <Button data-testid="overview-sections">
          <Icon icon={PanelsTopLeft} size="sm" />
          {t('reputation.overview.sections')}
        </Button>
      </PopoverTrigger>
      <PopoverContent className="w-64" data-testid="overview-sections-popover">
        <p className="pb-2 text-body-medium text-text">{t('reputation.overview.sectionsTitle')}</p>
        <ul className="flex flex-col gap-1">
          {order.map((s, i) => (
            <li key={s} className="flex items-center gap-2">
              <label className="flex min-w-0 flex-1 items-center gap-2 text-body text-text">
                <Checkbox checked={!hidden.includes(s)} onCheckedChange={(on) => setHidden(on === true ? hidden.filter((x) => x !== s) : [...hidden, s])} data-testid={`overview-section-toggle-${s}`} />
                <span className="truncate">{t(SECTION_LABEL[s])}</span>
              </label>
              <Button size="icon-sm" variant="ghost" disabled={i === 0} onClick={() => move(i, -1)} aria-label={t('reputation.overview.moveUp', { section: t(SECTION_LABEL[s]) })}>
                <Icon icon={ChevronUp} size="sm" />
              </Button>
              <Button size="icon-sm" variant="ghost" disabled={i === order.length - 1} onClick={() => move(i, 1)} aria-label={t('reputation.overview.moveDown', { section: t(SECTION_LABEL[s]) })}>
                <Icon icon={ChevronDown} size="sm" />
              </Button>
            </li>
          ))}
        </ul>
        <Button
          className="mt-3 w-full"
          onClick={() => {
            setOpen(false);
            void layout.save({ sections: order, hidden });
          }}
          data-testid="overview-sections-apply"
        >
          <Icon icon={Check} size="sm" />
          {t('reputation.overview.apply')}
        </Button>
      </PopoverContent>
    </Popover>
  );
}

type Overview = ToolOutput<'reputation.overview.get'>;
type StepId = keyof Overview['steps'];

const STEP_GO: Record<StepId, { tab: ReputationTab; search?: ReputationSearch } | 'ask'> = {
  businessProfile: { tab: 'google-profile' },
  reviewLink: { tab: 'settings', search: { section: 'review-link' } },
  reviewsAi: { tab: 'settings', search: { section: 'reviews-ai' } },
  reviewWidget: { tab: 'widgets' },
  firstRequest: 'ask',
  morePlatforms: { tab: 'settings', search: { section: 'integrations' } },
};
const STEP_ORDER: readonly StepId[] = ['businessProfile', 'reviewLink', 'reviewsAi', 'reviewWidget', 'firstRequest', 'morePlatforms'];

function GetStarted({ onAsk, onSkip, overview }: { onAsk: () => void; onSkip: () => void; overview: Overview | undefined }) {
  const { t } = useApp();
  if (!overview || overview.done >= overview.total) return null;
  const steps = STEP_ORDER.map((id) => ({ id, done: overview.steps[id] }));
  return (
    <section className="flex flex-col gap-6 border-b border-border pb-6" data-testid="overview-get-started">
      <div className="flex min-w-0 flex-1 flex-col gap-3">
        <div className="flex flex-wrap items-center justify-between gap-2">
          <h2 className="text-body-medium text-text">{t('reputation.start.title')}</h2>
          <span className="flex items-center gap-3">
            <span className="flex items-center gap-3" role="img" aria-label={t('reputation.start.progress', { done: overview.done, total: overview.total })}>
              {steps.map((s) => (
                <span key={s.id} className={cn('h-2 w-8 rounded-full', s.done ? 'bg-accent' : 'bg-chip')} />
              ))}
            </span>
            <button type="button" className="text-body-medium text-text-accent hover:underline" onClick={onSkip} data-testid="overview-skip">
              {t('reputation.start.skip')}
            </button>
          </span>
        </div>
        <ul className="grid gap-2 md:grid-cols-2">
          {steps.map((s) => (
            <li key={s.id} className={cn('flex min-h-10 items-center gap-3 rounded-md border border-border px-2.5 py-2', s.done && 'bg-surface-subtle')} data-testid={`overview-step-${s.id}`} data-done={s.done ? 'yes' : 'no'}>
              <Icon icon={s.done ? CircleCheck : Circle} size="md" className={s.done ? 'text-accent' : 'text-border-control'} />
              <span className={cn('min-w-0 flex-1 text-body-medium', s.done ? 'text-text-muted line-through' : 'text-text-secondary')}>{t(`reputation.start.step.${s.id}` as MessageKey)}</span>
              {!s.done ? <StepGo go={STEP_GO[s.id]} onAsk={onAsk} /> : null}
            </li>
          ))}
        </ul>
      </div>
    </section>
  );
}

function StepGo({ go, onAsk }: { go: (typeof STEP_GO)[StepId]; onAsk: () => void }) {
  const { t } = useApp();
  const look = 'inline-flex items-center gap-1 text-body-medium text-text-accent hover:underline';
  if (go === 'ask')
    return (
      <button type="button" className={look} onClick={onAsk} data-testid="overview-step-go">
        {t('reputation.start.go')}
        <Icon icon={ArrowRight} size="sm" className="rtl:-scale-x-100" />
      </button>
    );
  return (
    <TabButton variant="ghost" size="sm" className="text-text-accent" tab={go.tab} {...(go.search ? { search: go.search } : {})} testId="overview-step-go">
      {t('reputation.start.go')}
      <Icon icon={ArrowRight} size="sm" className="rtl:-scale-x-100" />
    </TabButton>
  );
}

const TREND = ['reputation.reviews', 'reputation.average-rating'] as const;
const RESPONSE = ['reputation.reply-rate', 'reputation.reply-time', 'reputation.replied'] as const;
const REQUESTS = ['reputation.requests-sent', 'reputation.requests-clicked', 'reputation.request-review-rate'] as const;
const BY_DAY = ['reputation.reviews'] as const;
type ShownMetric = (typeof TREND)[number] | (typeof RESPONSE)[number] | (typeof REQUESTS)[number];
const METRIC_LABEL = { 'reputation.reviews': 'reputation.overview.reputation.reviews', 'reputation.average-rating': 'reputation.overview.reputation.average-rating', 'reputation.reply-rate': 'reputation.overview.reputation.reply-rate', 'reputation.reply-time': 'reputation.overview.reputation.reply-time', 'reputation.replied': 'reputation.overview.reputation.replied', 'reputation.requests-sent': 'reputation.overview.reputation.requests-sent', 'reputation.requests-clicked': 'reputation.overview.reputation.requests-clicked', 'reputation.request-review-rate': 'reputation.overview.reputation.request-review-rate' } as const satisfies Record<ShownMetric, MessageKey>;
const FALL_IS_GOOD: readonly string[] = ['reputation.reply-time'];

function OverviewSection({ section, filters, overview, onAsk }: { section: Section; filters: Filters; overview: Overview | undefined; onAsk: () => void }) {
  const { t } = useApp();
  const title = t(SECTION_LABEL[section]);
  const body: Record<Section, () => ReactNode> = {
    reviews: () => <TrendBody filters={filters} onAsk={onAsk} />,
    responses: () => <ResponseBody filters={filters} />,
    requests: () => <RequestsBody filters={filters} onAsk={onAsk} />,
    'video-testimonials': () => <VideoBody overview={overview} />,
    'review-widgets': () => <WidgetsBody overview={overview} />,
    'qr-scans': () => <QrBody overview={overview} />,
    listings: () => <ListingsBody />,
  };
  return (
    <SectionCard title={title} testId={`overview-section-${section}`}>
      {body[section]()}
    </SectionCard>
  );
}

function useMetricInput(filters: Filters): { period: NonNullable<ReturnType<typeof periodInput>>; filter?: { field: string; op: 'is'; value: string } } | null {
  const zone = useZone();
  const period = periodInput({ from: filters.from, to: filters.to }, zone);
  if (!period) return null;
  return { period, ...(filters.sourceId ? { filter: { field: 'sourceId', op: 'is' as const, value: filters.sourceId } } : {}) };
}

function Figures({ metrics, results }: { metrics: readonly ShownMetric[]; results: { data?: MetricResult | undefined; error: ToolCallError | null }[] }) {
  const { t } = useApp();
  const text = useFigureText();
  return (
    <>
      <MetricError results={results} />
      <div className="grid grid-cols-2 gap-2 md:grid-cols-3">
        {metrics.map((metric, i) => {
          const q = results[i];
          const change = changeOf(q?.data, !FALL_IS_GOOD.includes(metric));
          return (
            <Stat
              key={metric}
              label={t(METRIC_LABEL[metric])}
              value={q?.data ? text(q.data.total, q.data.unit) : '—'}
              loading={q?.data === undefined && !q?.error}
              {...(change ? { change } : {})}
              {...(q?.data?.previous ? { hint: t('reputation.overview.before', { value: text(q.data.previous.total, q.data.unit) }) } : {})}
            />
          );
        })}
      </div>
    </>
  );
}

const nothing = (r: MetricResult | undefined) => r !== undefined && (r.total.value ?? 0) === 0 && (r.previous?.total.value ?? 0) === 0;

function TrendBody({ filters, onAsk }: { filters: Filters; onAsk: () => void }) {
  const { t } = useApp();
  const input = useMetricInput(filters);
  const figures = useMetrics(TREND, input ? { ...input, compare: 'previous-period' } : null);
  const [days] = useMetrics(BY_DAY, input ? { ...input, interval: 'day' } : null);
  const [ratings] = useMetrics(BY_DAY, input ? { ...input, breakdowns: ['rating'] } : null);
  const [sites] = useMetrics(BY_DAY, input ? { ...input, breakdowns: ['site'] } : null);
  if (nothing(figures[0]?.data))
    return (
      <Teaching
        icon={BarChart3}
        title={t('reputation.overview.empty.trend')}
        action={
          <Button variant="primary" onClick={onAsk}>
            {t('reputation.ask')}
          </Button>
        }
        testId="overview-empty-trend"
      />
    );
  return (
    <div className="flex flex-col gap-4">
      <Figures metrics={TREND} results={figures} />
      <MetricError results={[days, ratings, sites]} />
      <div className="grid gap-6 lg:grid-cols-3">
        <div className="flex flex-col gap-2">
          <h3 className="text-body-medium text-text-secondary">{t('reputation.overview.byRating')}</h3>
          <RatingBars result={ratings?.data} />
        </div>
        <div className="flex flex-col gap-2">
          <h3 className="text-body-medium text-text-secondary">{t('reputation.overview.bySite')}</h3>
          <BySite result={sites?.data} />
        </div>
        <div className="flex flex-col gap-2">
          <h3 className="text-body-medium text-text-secondary">{t('reputation.overview.byDay')}</h3>
          <SeriesColumns result={days?.data} label={t('reputation.overview.byDay')} testId="overview-series" />
        </div>
      </div>
    </div>
  );
}

function RatingBars({ result }: { result: MetricResult | undefined }) {
  const { t, format } = useApp();
  if (!result) return <Skeleton className="h-28 w-full" />;
  const count = (stars: number) => result.rows.find((r) => r.key['rating'] === String(stars))?.value ?? 0;
  const top = [5, 4, 3, 2, 1].reduce((most, stars) => Math.max(most, count(stars)), 1);
  return (
    <ul className="flex flex-col gap-2" data-testid="overview-ratings">
      {[5, 4, 3, 2, 1].map((stars) => (
        <li key={stars} className="flex items-center gap-2">
          <span className="w-14 shrink-0 whitespace-nowrap text-small text-text-muted">{t('reputation.stars', { count: stars })}</span>
          <span className="h-2 min-w-0 flex-1 overflow-hidden rounded-full bg-chip">
            <span className="block h-full w-(--bar) rounded-full bg-warning" style={{ '--bar': `${String((count(stars) / top) * 100)}%` } as CSSProperties} />
          </span>
          <span className="w-10 shrink-0 text-end font-mono text-mono-small text-text">{format.number(count(stars))}</span>
        </li>
      ))}
    </ul>
  );
}

function BySite({ result }: { result: MetricResult | undefined }) {
  const { t, format } = useApp();
  const sources = useToolQuery('review-sources.list', {});
  const label = (site: string | null) => (site === 'manual' ? t('reputation.addedByHand') : (sources.data?.sources.find((s) => s.site === site)?.siteLabel ?? site ?? '—'));
  if (!result) return <Skeleton className="h-28 w-full" />;
  if (result.rows.length === 0) return <p className="text-body text-text-muted">{t('reputation.overview.none')}</p>;
  return (
    <ul className="flex flex-col divide-y divide-border" data-testid="overview-sites">
      {[...result.rows]
        .sort((a, b) => (b.value ?? 0) - (a.value ?? 0))
        .map((r) => (
          <li key={r.key['site'] ?? ''} className="flex h-row items-center justify-between gap-2 text-body">
            <span className="truncate">{label(r.key['site'] ?? null)}</span>
            <span className="font-mono text-mono">{format.number(r.value ?? 0)}</span>
          </li>
        ))}
    </ul>
  );
}

function MetricError({ results }: { results: readonly ({ error: ToolCallError | null } | undefined)[] }) {
  const failed = results.find((q) => q?.error)?.error;
  if (!failed) return null;
  return <Notice tone={failed.code === 'forbidden' ? 'info' : 'danger'} title={failed.message} data-testid="overview-error" />;
}

function ResponseBody({ filters }: { filters: Filters }) {
  const { t } = useApp();
  const input = useMetricInput(filters);
  const [reviews] = useMetrics(BY_DAY, input ? { ...input, compare: 'previous-period' } : null);
  const figures = useMetrics(RESPONSE, input ? { ...input, compare: 'previous-period' } : null);
  if (nothing(reviews?.data))
    return (
      <Teaching
        icon={MessageSquareReply}
        title={t('reputation.overview.empty.response')}
        action={
          <TabButton variant="primary" tab="settings" search={{ section: 'integrations' }}>
            {t('reputation.startCollecting')}
          </TabButton>
        }
        testId="overview-empty-response"
      />
    );
  return <Figures metrics={RESPONSE} results={figures} />;
}

function RequestsBody({ filters, onAsk }: { filters: Filters; onAsk: () => void }) {
  const { t } = useApp();
  const input = useMetricInput(filters);
  const figures = useMetrics(REQUESTS, input ? { ...input, compare: 'previous-period' } : null);
  if (nothing(figures[0]?.data))
    return (
      <Teaching
        icon={Send}
        title={t('reputation.overview.empty.requests')}
        action={
          <Button variant="primary" onClick={onAsk}>
            {t('reputation.ask')}
          </Button>
        }
        testId="overview-empty-requests"
      />
    );
  return <Figures metrics={REQUESTS} results={figures} />;
}

function Counts({ items }: { items: { label: string; value: number }[] }) {
  const { format } = useApp();
  return (
    <div className="grid grid-cols-2 gap-2 md:grid-cols-3">
      {items.map((item) => (
        <Stat key={item.label} label={item.label} value={format.number(item.value)} />
      ))}
    </div>
  );
}

function VideoBody({ overview }: { overview: Overview | undefined }) {
  const { t } = useApp();
  const list = useWholeList('testimonials.list', 'testimonials', {});
  if (!list.data || !overview) return <Skeleton className="h-20 w-full" />;
  const of = (status: string) => list.data?.testimonials.filter((v) => v.status === status).length ?? 0;
  if (list.data.testimonials.length === 0 && overview.counts.videoCollectors === 0)
    return (
      <Teaching
        icon={Video}
        title={t('reputation.overview.empty.video')}
        action={
          <TabButton variant="primary" tab="video-testimonials">
            {t('reputation.overview.empty.video.action')}
          </TabButton>
        }
        testId="overview-empty-video"
      />
    );
  return (
    <Counts
      items={[
        { label: t('reputation.overview.video.collectors'), value: overview.counts.videoCollectors },
        { label: t('reputation.overview.video.received'), value: list.data.testimonials.filter((v) => v.video !== null).length },
        { label: t('reputation.overview.video.toReview'), value: of('waiting-review') },
        { label: t('reputation.overview.video.approved'), value: of('approved') },
      ]}
    />
  );
}

function WidgetsBody({ overview }: { overview: Overview | undefined }) {
  const { t } = useApp();
  if (!overview) return <Skeleton className="h-20 w-full" />;
  if (overview.counts.reviewWidgets === 0)
    return (
      <Teaching
        icon={LayoutList}
        title={t('reputation.overview.empty.widgets')}
        action={
          <TabButton variant="primary" tab="widgets">
            {t('reputation.overview.empty.widgets.action')}
          </TabButton>
        }
        testId="overview-empty-widgets"
      />
    );
  return (
    <Counts
      items={[
        { label: t('reputation.overview.widgets.made'), value: overview.counts.reviewWidgets },
        { label: t('reputation.overview.widgets.published'), value: overview.counts.publishedReviewWidgets },
      ]}
    />
  );
}

function QrBody({ overview }: { overview: Overview | undefined }) {
  const { t } = useApp();
  if (!overview) return <Skeleton className="h-20 w-full" />;
  if (overview.counts.qrCodes === 0)
    return (
      <Teaching
        icon={QrCode}
        title={t('reputation.overview.empty.qr')}
        action={
          <TabButton variant="primary" tab="settings" search={{ section: 'qr' }}>
            {t('reputation.overview.empty.qr.action')}
          </TabButton>
        }
        testId="overview-empty-qr"
      />
    );
  return (
    <Counts
      items={[
        { label: t('reputation.overview.qr.codes'), value: overview.counts.qrCodes },
        { label: t('reputation.overview.qr.scans'), value: overview.qrScans },
      ]}
    />
  );
}

function ListingsBody() {
  const { t } = useApp();
  const { listings } = useListings();
  if (listings === undefined) return <Skeleton className="h-20 w-full" />;
  if (listings.length === 0)
    return (
      <Teaching
        icon={Store}
        title={t('reputation.overview.empty.listings')}
        action={
          <TabButton variant="primary" tab="google-profile">
            {t('reputation.overview.empty.listings.action')}
          </TabButton>
        }
        testId="overview-empty-listings"
      />
    );
  return (
    <ul className="grid gap-2 md:grid-cols-3">
      {listings.map((l) => (
        <ListingScore key={l.id} sourceId={l.id} label={`${l.siteLabel} · ${l.name}`} />
      ))}
    </ul>
  );
}

function ListingScore({ sourceId, label }: { sourceId: string; label: string }) {
  const { t } = useApp();
  const profile = useToolQuery('business-profile.get', { sourceId });
  return (
    <li>
      <Stat label={label} value={profile.data ? t('reputation.listings.score', { score: profile.data.completeness }) : '—'} loading={!profile.data && !profile.error} />
    </li>
  );
}

function CompetitorAnalysis() {
  const { t } = useApp();
  return (
    <TabPage testId="reputation-competitors" className="gap-6">
      <Card className="gap-6 p-6">
        <div className="flex flex-col gap-4 rounded-lg bg-success-soft p-6 md:flex-row md:items-center">
          <span className="inline-flex size-16 shrink-0 items-center justify-center rounded-full bg-surface text-success">
            <Icon icon={Users} size="md" className="size-8" />
          </span>
          <div className="flex flex-col items-start gap-3">
            <h2 className="text-title-sm text-text">{t('reputation.competitors.bandTitle')}</h2>
            <Button onClick={() => document.getElementById('comp-name')?.focus()} data-testid="competitors-add-focus">
              <Icon icon={Users} size="sm" />
              {t('reputation.competitors.addOne')}
            </Button>
          </div>
        </div>
        <Insights />
        <CompetitorList />
      </Card>
    </TabPage>
  );
}

function Insights() {
  const { t, format } = useApp();
  const list = useToolQuery('reputation.competitors.list', {});
  const d = list.data;
  if (!d || d.competitors.length === 0) return null;
  const rated = d.competitors.filter((c) => c.rating !== null);
  const all = [{ rating: d.own.rating, reviewCount: d.own.reviewCount, own: true }, ...d.competitors.map((c) => ({ rating: c.rating, reviewCount: c.reviewCount, own: false }))];
  const rank = (by: (x: (typeof all)[number]) => number) => 1 + all.filter((x) => !x.own && by(x) > by(all[0] ?? x)).length;
  const best = rated.reduce<number | null>((top, c) => (c.rating !== null && (top === null || c.rating > top) ? c.rating : top), null);
  const gap = best !== null && d.own.rating !== null ? Math.round((best - d.own.rating) * 10) / 10 : null;
  const cards = [
    { id: 'rating', icon: Star, title: t('reputation.insight.rating'), value: d.own.rating === null ? '—' : t('reputation.insight.rank', { rank: rank((x) => x.rating ?? 0), total: all.length }) },
    { id: 'reviews', icon: MessageSquareReply, title: t('reputation.insight.reviews'), value: t('reputation.insight.rank', { rank: rank((x) => x.reviewCount), total: all.length }) },
    { id: 'gap', icon: BarChart3, title: t('reputation.insight.gap'), value: gap === null ? '—' : gap <= 0 ? t('reputation.insight.leading') : t('reputation.insight.behind', { gap: format.number(gap) }) },
  ];
  return (
    <div className="flex flex-col gap-3" data-testid="competitor-insights">
      <ul className="grid gap-4 md:grid-cols-3">
        {cards.map((c) => (
          <li key={c.id} className="flex flex-col gap-2 rounded-lg border border-border p-4">
            <span className="flex items-center gap-2 text-body-medium text-text-secondary">
              <Icon icon={c.icon} size="sm" />
              {c.title}
            </span>
            <span className="text-title-sm text-text" data-testid={`insight-${c.id}`}>
              {c.value}
            </span>
          </li>
        ))}
      </ul>
    </div>
  );
}
