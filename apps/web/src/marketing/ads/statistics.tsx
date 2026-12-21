// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Button, EmptyState, Notice, Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from '@mados/ui';
import { Link } from '@tanstack/react-router';
import { Plug } from 'lucide-react';
import { useMemo, useState } from 'react';
import { useToolQuery } from '../../api/api-context.tsx';
import { useApp } from '../../app-context.tsx';
import type { AdTabProps } from './ad-manager.tsx';
import { useNetworkLabel, type AdCampaignRow } from './common.tsx';
import { AdPeriodPicker, useAdPeriod } from './campaigns-parts.tsx';
import { CampaignStatistics } from './statistics-campaign.tsx';
import { AdSummary, AdTrends, PAGE_METRICS, useAdMetrics } from './statistics-summary.tsx';
import { StatTable, useFigureColumns, type StatColumn } from './statistics-table.tsx';
import { useSaleColumns } from './statistics-sales.tsx';
import type { AdsSearch } from './search.ts';

const ALL = 'all';
const LIMIT = 200;

export function StatisticsTab(props: AdTabProps) {
  return props.search.campaign ? <CampaignStatistics {...props} campaignId={props.search.campaign} /> : <AllStatistics {...props} />;
}

function AllStatistics({ subAccountId, search, set }: AdTabProps) {
  const { t, format } = useApp();
  const label = useNetworkLabel();
  const period = useAdPeriod(search);
  const accounts = useToolQuery('ad-accounts.list', {});
  const networks = useMemo(() => [...new Set((accounts.data?.adAccounts ?? []).map((a) => a.network))], [accounts.data]);
  const network = search.networks?.length === 1 ? search.networks[0] : undefined;
  const list = useToolQuery('ad-campaigns.list', { ...(network ? { networks: [network] } : {}), from: period.from, to: period.to, limit: LIMIT });
  const reads = useAdMetrics(PAGE_METRICS, period, network ? { field: 'network', op: 'is', value: network } : undefined);
  const [q, setQ] = useState(search.q ?? '');
  const figureColumns = useFigureColumns<AdCampaignRow>();
  const saleColumns = useSaleColumns<AdCampaignRow>(period, network ? { field: 'network', op: 'is', value: network } : undefined);
  const rows = list.data?.adCampaigns ?? [];
  const words = q.trim().toLowerCase();
  const shown = words ? rows.filter((c) => c.name.toLowerCase().includes(words)) : rows;

  if (accounts.data && accounts.data.adAccounts.length === 0)
    return (
      <div>
        <EmptyState
          icon={Plug}
          title={t('ads.campaigns.noAccountTitle')}
          action={
            <Button variant="primary" onClick={() => set({ tab: 'settings' })} data-testid="ads-statistics-connect">
              {t('ads.campaigns.noAccountAction')}
            </Button>
          }
          data-testid="ads-statistics-no-account"
        />
      </div>
    );

  const drill = (c: AdCampaignRow): AdsSearch => {
    const next: AdsSearch = { ...search, tab: 'statistics', campaign: c.id };
    delete next.level;
    return next;
  };
  const name: StatColumn<AdCampaignRow> = {
    key: 'name',
    label: t('ads.statistics.col.campaign'),
    cell: (c) => (
      <Link to="/s/$subAccountId/marketing/ads" params={{ subAccountId }} search={drill(c)} className="truncate text-body-medium text-text-accent hover:underline" data-testid="ads-statistics-campaign-link">
        {c.name}
      </Link>
    ),
    csv: (c) => c.name,
  };

  return (
    <div className="flex flex-col gap-5" data-testid="ads-statistics">
      <div className="flex flex-wrap items-center justify-between gap-3">
        <Select value={network ?? ALL} onValueChange={(v) => set({ networks: v === ALL ? undefined : [v] })}>
          <SelectTrigger className="w-56" aria-label={t('ads.campaigns.networks')} data-testid="ads-statistics-network">
            <SelectValue />
          </SelectTrigger>
          <SelectContent>
            <SelectItem value={ALL}>{t('ads.campaigns.allNetworks')}</SelectItem>
            {networks.map((n) => (
              <SelectItem key={n} value={n}>
                {label(n)}
              </SelectItem>
            ))}
          </SelectContent>
        </Select>
        <AdPeriodPicker search={search} set={set} testId="ads-statistics-period" />
      </div>

      {list.error && list.data === undefined ? (
        <Notice
          tone="danger"
          title={t('ads.statistics.readError')}
          description={list.error.message}
          action={
            <Button size="sm" onClick={() => void list.refresh()}>
              {t('records.retry')}
            </Button>
          }
          data-testid="ads-statistics-error"
        />
      ) : (
        <>
          <section className="flex flex-col gap-2">
            <h2 className="text-heading text-text">{t('ads.statistics.summary')}</h2>
            <AdSummary reads={reads} testId="ads-statistics-summary" />
          </section>

          <section className="flex flex-col gap-2">
            <h2 className="text-heading text-text">{t('ads.statistics.performance')}</h2>
            <AdTrends reads={reads} />
          </section>

          <section className="flex flex-col gap-2">
            <h2 className="text-heading text-text">{t('ads.statistics.details')}</h2>
            <div className="rounded-lg border border-border bg-surface p-4">
              <StatTable
                rows={shown}
                name={name}
                columns={[...figureColumns.slice(0, 1), ...saleColumns, ...figureColumns.slice(1)]}
                search={{ value: q, onChange: setQ, placeholder: t('ads.statistics.search') }}
                fileName={`ad-campaigns-${period.from}-${period.to}.csv`}
                emptyText={list.data === undefined ? t('ads.statistics.loading') : rows.length === 0 ? t('ads.statistics.noCampaigns') : t('ads.statistics.noMatch')}
                testId="ads-statistics-campaigns"
              />
              {rows.length >= LIMIT ? <p className="mt-2 text-small text-text-muted">{t('ads.campaigns.capped', { count: format.number(LIMIT) })}</p> : null}
            </div>
          </section>
        </>
      )}
    </div>
  );
}
