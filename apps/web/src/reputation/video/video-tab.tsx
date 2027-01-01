// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Button, Icon, cn } from '@mados/ui';
import { useNavigate, useParams, useSearch } from '@tanstack/react-router';
import { ArrowRight, Circle, CircleCheck, Plus, Video } from 'lucide-react';
import { useState } from 'react';
import { useToolQuery } from '../../api/api-context.tsx';
import { useApp } from '../../app-context.tsx';
import type { MessageKey } from '../../i18n/translator.ts';
import { useAct } from '../../money/common.tsx';
import { PageTitle, TabLink, TabPage, Teaching } from '../parts.tsx';
import { AskDialog } from '../reviews.tsx';
import type { ReputationSearch } from '../search.ts';
import { CardsLoading, CollectorGrid, CollectorsView, useCreateCollector } from './collectors.tsx';
import { NO_FILTERS, ResponseCard, TestimonialList, type ResponseFilters } from './responses.tsx';
import { useWholeList } from '../../shared/pages.tsx';

type View = 'overview' | 'collectors' | 'responses';
const VIEWS: readonly View[] = ['overview', 'collectors', 'responses'];

export function VideoTestimonialsTab() {
  const { t } = useApp();
  const { subAccountId } = useParams({ strict: false });
  const navigate = useNavigate();
  const search: ReputationSearch = useSearch({ strict: false });
  const view: View = search.view ?? 'overview';
  const create = useCreateCollector();
  const [filters, setFilters] = useState<ResponseFilters>(NO_FILTERS);
  const [asking, setAsking] = useState<{ collectorId: string | null } | null>(null);
  const show = (next: View) => {
    if (subAccountId) void navigate({ to: '/s/$subAccountId/reputation/$tab', params: { subAccountId, tab: 'video-testimonials' }, search: next === 'overview' ? {} : { view: next } });
  };
  const responsesOf = (collectorId: string) => {
    setFilters({ ...NO_FILTERS, collectorId });
    show('responses');
  };
  const share = (collectorId: string) => setAsking({ collectorId });
  return (
    <TabPage testId="video-testimonials">
      <PageTitle
        title={t('reputation.video.title')}
        actions={
          <>
            <Button onClick={() => setAsking({ collectorId: null })} data-testid="video-send-request">
              {t('reputation.video.sendRequest')}
            </Button>
            <Button variant="primary" onClick={() => void create()} data-testid="video-create-collector">
              <Icon icon={Plus} size="sm" />
              {t('reputation.video.createCollector')}
            </Button>
          </>
        }
      />
      <div role="tablist" aria-label={t('reputation.video.title')} className="flex gap-6 overflow-x-auto">
        {VIEWS.map((v) => (
          <button
            key={v}
            type="button"
            role="tab"
            aria-selected={v === view}
            onClick={() => show(v)}
            className={cn('-mb-px shrink-0 border-b-2 pb-1.5 text-body-medium pointer-coarse:inline-flex pointer-coarse:min-h-control pointer-coarse:items-end', v === view ? 'border-accent text-text-accent' : 'border-transparent text-text hover:text-text-accent')}
            data-testid={`video-view-${v}`}
          >
            {t(`reputation.video.view.${v}` as MessageKey)}
          </button>
        ))}
      </div>
      {view === 'overview' ? <Overview onCreate={() => void create()} onShare={share} onResponses={responsesOf} onShowAll={show} /> : null}
      {view === 'collectors' ? <CollectorsView onShare={share} onResponses={responsesOf} onCreate={() => void create()} /> : null}
      {view === 'responses' ? <TestimonialList filters={filters} setFilters={setFilters} onCreate={() => void create()} /> : null}
      <AskDialog open={asking !== null} onClose={() => setAsking(null)} {...(asking?.collectorId ? { collectorId: asking.collectorId } : {})} />
    </TabPage>
  );
}

function Overview({ onCreate, onShare, onResponses, onShowAll }: { onCreate: () => void; onShare: (id: string) => void; onResponses: (id: string) => void; onShowAll: (view: View) => void }) {
  const { t } = useApp();
  const collectors = useToolQuery('testimonials.collectors.list', {});
  const recent = useToolQuery('testimonials.list', { limit: 6 });
  const names = new Map((collectors.data?.collectors ?? []).map((c) => [c.id, c.name]));
  const received = (recent.data?.testimonials ?? []).filter((x) => x.video !== null || x.status === 'withdrawn');
  return (
    <div className="flex flex-col gap-8" data-testid="video-overview">
      <GetStarted onCreate={onCreate} onShare={onShare} onShowAll={onShowAll} />
      <section className="flex flex-col gap-3" data-testid="video-overview-collectors">
        <div className="flex items-center justify-between gap-2">
          <h2 className="text-title-sm text-text">{t('reputation.video.view.collectors')}</h2>
          {(collectors.data?.collectors.length ?? 0) > 3 ? (
            <Button variant="ghost" size="sm" onClick={() => onShowAll('collectors')}>
              {t('reputation.video.viewAll')}
            </Button>
          ) : null}
        </div>
        {collectors.data === undefined ? (
          <CardsLoading />
        ) : collectors.data.collectors.length === 0 ? (
          <div>
            <Teaching
              icon={Video}
              title={t('reputation.video.collectors.empty')}
                action={
                <Button variant="primary" onClick={onCreate} data-testid="overview-create-collector">
                  {t('reputation.video.createCollector')}
                </Button>
              }
            />
          </div>
        ) : (
          <CollectorGrid collectors={collectors.data.collectors.slice(0, 4)} onShare={onShare} onResponses={onResponses} />
        )}
      </section>
      <section className="flex flex-col gap-3" data-testid="video-overview-responses">
        <div className="flex items-center justify-between gap-2">
          <h2 className="text-title-sm text-text">{t('reputation.video.recentResponses')}</h2>
          {received.length > 0 ? (
            <Button variant="ghost" size="sm" onClick={() => onShowAll('responses')}>
              {t('reputation.video.viewAll')}
            </Button>
          ) : null}
        </div>
        {recent.data === undefined ? (
          <CardsLoading />
        ) : received.length === 0 ? (
          <div>
            <Teaching icon={Video} title={t('reputation.video.responses.empty')} />
          </div>
        ) : (
          <div className="grid gap-4 lg:grid-cols-2 2xl:grid-cols-3">
            {received.slice(0, 3).map((x) => (
              <ResponseCard key={x.id} item={x} collectorName={x.collectorId ? (names.get(x.collectorId) ?? null) : null} />
            ))}
          </div>
        )}
      </section>
    </div>
  );
}

type Step = { id: 'collector' | 'request' | 'video' | 'widget'; done: boolean };

function GetStarted({ onCreate, onShare, onShowAll }: { onCreate: () => void; onShare: (id: string) => void; onShowAll: (view: View) => void }) {
  const { t } = useApp();
  const act = useAct();
  const layout = useToolQuery('reputation.layout.get', {});
  const collectors = useToolQuery('testimonials.collectors.list', {});
  const requests = useWholeList('review-requests.list', 'requests', layout.data?.videoGetStartedSkipped === false ? {} : null);
  const videos = useToolQuery('testimonials.list', { limit: 1, status: 'approved' });
  const waiting = useToolQuery('testimonials.list', { limit: 1, status: 'waiting-review' });
  const widgets = useToolQuery('review-widgets.list', {});
  if (layout.data === undefined || layout.data.videoGetStartedSkipped) return null;
  if (collectors.data === undefined || requests.data === undefined || videos.data === undefined || waiting.data === undefined || widgets.data === undefined) return null;
  const first = collectors.data.collectors.find((c) => c.status === 'published') ?? null;
  const steps: Step[] = [
    { id: 'collector', done: collectors.data.collectors.length > 0 },
    { id: 'request', done: requests.data.requests.some((r) => r.collectorId !== null) },
    { id: 'video', done: videos.data.testimonials.length > 0 || waiting.data.testimonials.length > 0 || collectors.data.collectors.some((c) => c.responses > 0) },
    { id: 'widget', done: widgets.data.widgets.some((w) => w.status === 'published' && (w.videos || w.design.reviewType === 'videos')) },
  ];
  if (steps.every((s) => s.done)) return null;
  const done = steps.filter((s) => s.done).length;
  const skip = () => void act({ tool: 'reputation.layout.set', input: { videoGetStartedSkipped: true }, done: () => t('reputation.video.start.skipped'), refresh: ['reputation.layout.get'] });
  const go = (step: Step) => {
    if (step.id === 'collector') onCreate();
    else if (step.id === 'request') {
      if (first) onShare(first.id);
      else onShowAll('collectors');
    } else if (step.id === 'video') onShowAll('collectors');
  };
  return (
    <section className="flex flex-col gap-4 border-b border-border pb-6" data-testid="video-get-started">
      <div className="flex flex-wrap items-center justify-between gap-2">
        <h2 className="text-body-medium text-text">{t('reputation.video.start.title')}</h2>
        <span className="flex items-center gap-3">
          <span className="flex items-center gap-3" role="img" aria-label={t('reputation.video.start.progress', { done, total: steps.length })}>
            {steps.map((s) => (
              <span key={s.id} className={cn('h-2 w-8 rounded-full', s.done ? 'bg-accent' : 'bg-chip')} />
            ))}
          </span>
          <button type="button" className="tap-area text-body-medium text-text hover:text-text-accent pointer-coarse:relative" onClick={skip} data-testid="video-start-skip">
            {t('reputation.video.start.skip')}
          </button>
        </span>
      </div>
      <ul className="grid gap-2 md:grid-cols-2">
        {steps.map((s) => (
          <li key={s.id} className={cn('flex min-h-10 items-center gap-3 rounded-md border border-border px-2.5 py-2', s.done && 'bg-surface-subtle')} data-testid={`video-step-${s.id}`}>
            <Icon icon={s.done ? CircleCheck : Circle} size="md" className={s.done ? 'text-accent' : 'text-border-control'} />
            <span className={cn('min-w-0 flex-1 text-body-medium', s.done ? 'text-text-muted line-through' : 'text-text-secondary')}>{t(`reputation.video.start.step.${s.id}` as MessageKey)}</span>
            {!s.done ? (
              s.id === 'widget' ? (
                <TabLink tab="widgets" className="tap-area inline-flex items-center gap-1 text-body-medium text-text-accent hover:underline pointer-coarse:relative" testId="video-step-go">
                  {t('reputation.video.start.go')}
                  <Icon icon={ArrowRight} size="sm" className="rtl:-scale-x-100" />
                </TabLink>
              ) : (
                <button type="button" className="tap-area inline-flex items-center gap-1 text-body-medium text-text-accent hover:underline pointer-coarse:relative" onClick={() => go(s)} data-testid="video-step-go">
                  {t('reputation.video.start.go')}
                  <Icon icon={ArrowRight} size="sm" className="rtl:-scale-x-100" />
                </button>
              )
            ) : null}
          </li>
        ))}
      </ul>
    </section>
  );
}
