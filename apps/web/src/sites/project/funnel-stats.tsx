// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Badge, EmptyState, Mono, Select, SelectContent, SelectItem, SelectTrigger, SelectValue, Skeleton, Stat, Table, TableBody, TableCell, TableHead, TableHeader, TableRow } from '@mados/ui';
import { Link } from '@tanstack/react-router';
import { ChartColumn } from 'lucide-react';
import { useState, type ReactNode } from 'react';
import { useToolQuery } from '../../api/api-context.tsx';
import type { ToolOutput } from '../../api/tools.generated.ts';
import { useApp } from '../../app-context.tsx';
import { ReadNotice } from '../../settings/access.tsx';
import type { Project } from '../types.ts';

const PERIODS = [7, 30, 90] as const;
type Row = ToolOutput<'sites.funnels.stats'>['steps'][number];
type Amounts = Row['sales'];

export function FunnelStats({ project, subAccountId }: { project: Project; subAccountId: string }) {
  const { t, format } = useApp();
  const [days, setDays] = useState<(typeof PERIODS)[number]>(30);
  const [end] = useState(() => {
    const to = new Date();
    to.setUTCHours(23, 59, 59, 0);
    return to.getTime();
  });
  const read = useToolQuery('sites.funnels.stats', { projectId: project.id, from: new Date(end - days * 86_400_000).toISOString(), to: new Date(end).toISOString() });
  const steps = read.data?.steps ?? [];
  const money = (list: Amounts) => (list.length === 0 ? '—' : list.map((m) => format.micros(m.amountMicros, m.currency)).join(' · '));
  const rate = (n: number | null) => (n === null ? '—' : t('sites.stats.percent', { n: format.number(Math.round(n * 1000) / 10) }));
  const total = (key: 'views' | 'uniqueViews' | 'optIns' | 'orders') => steps.filter((s) => !s.removed).reduce((n, s) => n + s[key], 0);
  const sales = steps.flatMap((s) => s.sales);
  const salesByCurrency = [...sales.reduce((by, m) => by.set(m.currency, (by.get(m.currency) ?? 0) + m.amountMicros), new Map<string, number>())].map(([currency, amountMicros]) => ({ currency, amountMicros }));

  const row = (s: Row | (Row['versions'][number] & { pageId?: string }), label: ReactNode, key: string) => (
    <TableRow key={key} data-testid="funnel-stat-row">
      <TableCell className="min-w-40 max-w-60">{label}</TableCell>
      <TableCell className="text-end"><Mono>{format.number(s.views)}</Mono></TableCell>
      <TableCell className="hidden text-end md:table-cell"><Mono>{format.number(s.uniqueViews)}</Mono></TableCell>
      <TableCell className="text-end"><Mono>{format.number(s.optIns)}</Mono></TableCell>
      <TableCell className="hidden text-end sm:table-cell"><Mono>{rate(s.optInRate)}</Mono></TableCell>
      <TableCell className="text-end"><Mono>{format.number(s.orders)}</Mono></TableCell>
      <TableCell className="hidden text-end lg:table-cell"><Mono>{rate(s.salesRate)}</Mono></TableCell>
      <TableCell className="text-end"><Mono>{money(s.sales)}</Mono></TableCell>
      <TableCell className="hidden text-end lg:table-cell"><Mono>{money(s.averageCart)}</Mono></TableCell>
      <TableCell className="hidden text-end xl:table-cell"><Mono>{money(s.earningsPerView)}</Mono></TableCell>
    </TableRow>
  );

  return (
    <section className="flex flex-col gap-4" data-testid="part-stats-view">
      <div className="flex flex-wrap items-end justify-between gap-2">
        <h2 className="text-title-sm text-text">{t('sites.stats.title')}</h2>
        <Select value={String(days)} onValueChange={(value) => setDays(Number(value) as (typeof PERIODS)[number])}>
          <SelectTrigger className="w-36" aria-label={t('sites.analytics.period')} data-testid="stats-period">
            <SelectValue />
          </SelectTrigger>
          <SelectContent>
            {PERIODS.map((d) => (
              <SelectItem key={d} value={String(d)}>
                {t('sites.analytics.lastDays', { days: d })}
              </SelectItem>
            ))}
          </SelectContent>
        </Select>
      </div>
      {read.error ? <ReadNotice title={t('sites.list.readError')} error={read.error} /> : null}
      <div className="grid grid-cols-2 gap-3 lg:grid-cols-4">
        <Stat label={t('sites.stats.views')} value={read.data ? format.number(total('views')) : '—'} loading={!read.data && !read.error} />
        <Stat label={t('sites.stats.optIns')} value={read.data ? format.number(total('optIns')) : '—'} loading={!read.data && !read.error} />
        <Stat label={t('sites.stats.orders')} value={read.data ? format.number(total('orders')) : '—'} loading={!read.data && !read.error} />
        <Stat label={t('sites.stats.sales')} value={read.data ? money(salesByCurrency) : '—'} loading={!read.data && !read.error} />
      </div>
      {!read.data && !read.error ? <Skeleton className="h-40 w-full" /> : null}
      {read.data && steps.length === 0 ? <EmptyState icon={ChartColumn} title={t('sites.stats.none')} /> : null}
      {steps.length > 0 ? (
        <div className="overflow-x-auto">
          <Table aria-label={t('sites.stats.title')}>
            <TableHeader>
              <tr>
                <TableHead>{t('sites.stats.step')}</TableHead>
                <TableHead className="text-end">{t('sites.stats.views')}</TableHead>
                <TableHead className="hidden text-end md:table-cell">{t('sites.stats.unique')}</TableHead>
                <TableHead className="text-end">{t('sites.stats.optIns')}</TableHead>
                <TableHead className="hidden text-end sm:table-cell">{t('sites.stats.optInRate')}</TableHead>
                <TableHead className="text-end">{t('sites.stats.orders')}</TableHead>
                <TableHead className="hidden text-end lg:table-cell">{t('sites.stats.salesRate')}</TableHead>
                <TableHead className="text-end">{t('sites.stats.sales')}</TableHead>
                <TableHead className="hidden text-end lg:table-cell">{t('sites.stats.averageCart')}</TableHead>
                <TableHead className="hidden text-end xl:table-cell">{t('sites.stats.perView')}</TableHead>
              </tr>
            </TableHeader>
            <TableBody>
              {steps.flatMap((s, i) => [
                row(
                  s,
                  <span className="flex min-w-0 items-center gap-2">
                    <Mono className="w-5 shrink-0 text-mono-meta text-text-muted">{s.removed ? '' : i + 1}</Mono>
                    <span className="truncate">{s.name ?? t('sites.stats.removedStep')}</span>
                    {s.removed ? <Badge>{t('sites.stats.removed')}</Badge> : null}
                  </span>,
                  s.pageId,
                ),
                ...s.versions.map((v) => row(v, <span className="ps-4 text-text-secondary">{t('sites.stats.version', { version: v.version.toUpperCase() })}</span>, `${s.pageId}:${v.version}`)),
              ])}
            </TableBody>
          </Table>
        </div>
      ) : null}
      <Link to="/s/$subAccountId/payments" params={{ subAccountId }} className="self-start text-small text-accent hover:underline" data-testid="stats-payments">
        {t('sites.stats.toPayments')}
      </Link>
    </section>
  );
}
