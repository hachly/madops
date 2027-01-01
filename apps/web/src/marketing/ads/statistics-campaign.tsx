// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Button, Icon, Notice, Skeleton, Tabs, TabsList, TabsTrigger } from '@mados/ui';
import { ArrowLeft, CalendarCheck, CalendarClock, CircleDot, Target } from 'lucide-react';
import type { ReactNode } from 'react';
import { useToolQuery } from '../../api/api-context.tsx';
import { useApp } from '../../app-context.tsx';
import type { AdTabProps } from './ad-manager.tsx';
import { useZonedFormat } from '../common.tsx';
import { adDaysIn, DeliveryChip, refusalDetail, useObjectiveLabel, type AdRow, type AdSetRow } from './common.tsx';
import { AdPeriodPicker, NetworkMark, useAdPeriod } from './campaigns-parts.tsx';
import { AdSummary, SUMMARY_METRICS, useAdMetrics } from './statistics-summary.tsx';
import { StatTable, useFigureColumns, type StatColumn } from './statistics-table.tsx';
import { SaleTiles } from './statistics-sales.tsx';
import { useWholeList } from '../../shared/pages.tsx';

export function CampaignStatistics({ search, set, campaignId }: AdTabProps & { campaignId: string }) {
  const { t, format, prefs } = useApp();
  const objective = useObjectiveLabel();
  const period = useAdPeriod(search);
  const range = { from: period.from, to: period.to };
  const campaign = useToolQuery('ad-campaigns.get', { id: campaignId, ...range });
  const accounts = useToolQuery('ad-accounts.list', {});
  const daysIn = adDaysIn(accounts.data?.adAccounts.find((a) => a.id === campaign.data?.adAccountId));
  const inAccount = useZonedFormat(daysIn ?? prefs.timeZone);
  const sets = useWholeList('ad-sets.list', 'adSets', { adCampaignId: campaignId, ...range });
  const ads = useWholeList('ads.list', 'ads', { adCampaignId: campaignId, ...range });
  const reads = useAdMetrics(SUMMARY_METRICS, period, { field: 'adCampaignId', op: 'is', value: campaignId });
  const setColumns = useFigureColumns<AdSetRow>();
  const adColumns = useFigureColumns<AdRow>();
  const level = search.level ?? 'ads';
  const back = () => set({ campaign: undefined, level: undefined });
  const c = campaign.data;

  const backButton = (
    <Button variant="ghost" size="icon" aria-label={t('ads.statistics.back')} onClick={back} data-testid="ads-statistics-back">
      <Icon icon={ArrowLeft} size="md" className="rtl:-scale-x-100" />
    </Button>
  );

  if (campaign.error && c === undefined)
    return (
      <div className="flex flex-col gap-4" data-testid="ads-statistics-campaign">
        <div className="flex flex-wrap items-center justify-between gap-3">
          {backButton}
          <AdPeriodPicker search={search} set={set} testId="ads-statistics-campaign-period" />
        </div>
        <Notice tone="danger" title={campaign.error.code === 'not_found' ? t('ads.statistics.campaignGone') : t('ads.statistics.campaignError')} {...refusalDetail(campaign.error)} data-testid="ads-statistics-campaign-error" />
      </div>
    );

  const setRows = sets.data?.adSets ?? [];
  const setName = new Map(setRows.map((s) => [s.id, s.name]));
  const starts = setRows.map((s) => s.startsAt).filter((d): d is string => d !== null);
  const started = starts.length ? starts.reduce((a, b) => (a < b ? a : b)) : null;
  const openEnded = setRows.some((s) => s.startsAt !== null && s.endsAt === null);
  const ends = setRows.map((s) => s.endsAt).filter((d): d is string => d !== null);
  const ended = ends.length ? ends.reduce((a, b) => (a > b ? a : b)) : null;
  const when = (iso: string) => (daysIn ? inAccount.date(new Date(iso)) : `${format.date(new Date(iso))} ${format.time(new Date(iso))}`);

  const setNameColumn: StatColumn<AdSetRow> = { key: 'name', label: t('ads.statistics.col.adSet'), cell: (s) => <span className="truncate text-body-medium text-text">{s.name}</span>, csv: (s) => s.name };
  const adName: StatColumn<AdRow> = { key: 'name', label: t('ads.statistics.col.ad'), cell: (a) => <span className="truncate text-body-medium text-text">{a.name}</span>, csv: (a) => a.name };
  const adSetColumn: StatColumn<AdRow> = {
    key: 'adSet',
    label: t('ads.statistics.col.adSet'),
    cell: (a) => <span className="truncate text-body text-text-secondary">{a.adSetId ? (setName.get(a.adSetId) ?? '—') : '—'}</span>,
    csv: (a) => (a.adSetId ? (setName.get(a.adSetId) ?? '') : ''),
  };
  const tabs = (
    <Tabs value={level} onValueChange={(v) => set({ level: v === 'sets' ? 'sets' : undefined })}>
      <TabsList aria-label={t('ads.statistics.levels')}>
        <TabsTrigger value="ads" data-testid="ads-statistics-level-ads">
          {t('ads.statistics.level.ads')}
        </TabsTrigger>
        <TabsTrigger value="sets" data-testid="ads-statistics-level-sets">
          {t('ads.statistics.level.sets')}
        </TabsTrigger>
      </TabsList>
    </Tabs>
  );
  const file = (what: string) => `${what}-${(c?.name ?? campaignId).replace(/[^\p{L}\p{N}]+/gu, '-').toLowerCase()}-${period.from}-${period.to}.csv`;

  return (
    <div className="flex flex-col gap-5" data-testid="ads-statistics-campaign">
      <div className="flex flex-wrap items-center justify-between gap-3">
        <div className="flex min-w-0 items-center gap-2">
          {backButton}
          {c ? (
            <div className="flex min-w-0 flex-col">
              <h2 className="truncate text-title-sm text-text" data-testid="ads-statistics-campaign-name">
                {c.name}
              </h2>
              <NetworkMark network={c.network} />
            </div>
          ) : (
            <Skeleton className="h-7 w-64" />
          )}
        </div>
        <AdPeriodPicker search={search} set={set} testId="ads-statistics-campaign-period" />
      </div>

      <dl className="grid grid-cols-2 gap-4 rounded-lg border border-border bg-surface p-5 md:grid-cols-4" data-testid="ads-statistics-facts">
        <Fact icon={CircleDot} label={t('ads.statistics.fact.status')}>
          {c ? <DeliveryChip delivery={c.delivery} /> : <Skeleton className="h-5 w-20" />}
        </Fact>
        <Fact icon={Target} label={t('ads.statistics.fact.objective')}>
          {c ? objective(c.objective) : <Skeleton className="h-5 w-24" />}
        </Fact>
        <Fact icon={CalendarClock} label={t('ads.statistics.fact.started')}>
          {sets.data === undefined ? <Skeleton className="h-5 w-24" /> : started ? when(started) : t('ads.statistics.fact.notStarted')}
        </Fact>
        <Fact icon={CalendarCheck} label={t('ads.statistics.fact.ends')}>
          {sets.data === undefined ? <Skeleton className="h-5 w-24" /> : openEnded ? t('ads.statistics.fact.noEnd') : ended ? when(ended) : '—'}
        </Fact>
      </dl>

      <section className="flex flex-col gap-2">
        <h2 className="text-heading text-text">{t('ads.statistics.summary')}</h2>
        <AdSummary reads={reads} testId="ads-statistics-campaign-summary" />
        <SaleTiles period={period} campaignId={campaignId} testId="ads-statistics-campaign-sales" />
      </section>

      <div className="rounded-lg border border-border bg-surface p-4">
        {level === 'sets' ? (
          sets.error && sets.data === undefined ? (
            <Notice tone="danger" title={t('ads.statistics.readError')} description={sets.error.message} />
          ) : (
            <StatTable
              key="sets"
              rows={setRows}
              name={setNameColumn}
              columns={setColumns}
              lead={tabs}
              fileName={file('ad-sets')}
              emptyText={sets.data === undefined ? t('ads.statistics.loading') : t('ads.statistics.noAdSets')}
              testId="ads-statistics-sets"
            />
          )
        ) : ads.error && ads.data === undefined ? (
          <Notice tone="danger" title={t('ads.statistics.readError')} description={ads.error.message} />
        ) : (
          <StatTable
            key="ads"
            rows={ads.data?.ads ?? []}
            name={adName}
            columns={[adSetColumn, ...adColumns]}
            lead={tabs}
            fileName={file('ads')}
            emptyText={ads.data === undefined ? t('ads.statistics.loading') : t('ads.statistics.noAds')}
            testId="ads-statistics-ads"
          />
        )}
      </div>
    </div>
  );
}

function Fact({ icon, label, children }: { icon: typeof CircleDot; label: string; children: ReactNode }) {
  return (
    <div className="flex min-w-0 flex-col gap-1">
      <dt className="inline-flex items-center gap-1.5 text-small text-text-muted">
        <Icon icon={icon} size="sm" />
        {label}
      </dt>
      <dd className="text-body-medium text-text">{children}</dd>
    </div>
  );
}
