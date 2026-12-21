// Copyright (c) 2026 Hachly Limited and contributors
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms: see LICENSE-EXCEPTION.md and NOTICE

import { Button, Card, Icon, Mono, Notice, Skeleton, Stat, Table, TableBody, TableCell, TableHead, TableHeader, TableRow } from '@mados/ui';
import { stringify } from 'csv-stringify/browser/esm/sync';
import { Download } from 'lucide-react';
import { useEffect, useState } from 'react';
import { ApiProvider, useApi, useScopedApi } from '../../api/api-context.tsx';
import type { ToolCallError, ToolClient } from '../../api/tools.ts';
import { useApp } from '../../app-context.tsx';
import { errorOf, saveBlob, todayIn, useMoney, type Money } from '../common.tsx';
import { SeriesChart, useMetricValue } from './charts.tsx';
import type { Compare, MetricResult, Preset } from './types.ts';
import { MetricStat } from './widgets.tsx';
import { ReportsView } from './report-list.tsx';

const ROLLUP_METRICS = [
  { key: 'contacts.new', label: 'money.report.rollup.contacts', riseIsGood: true },
  { key: 'opportunities.won-revenue', label: 'money.report.rollup.wonRevenue', riseIsGood: true },
  { key: 'calendars.bookings', label: 'money.report.rollup.appointments', riseIsGood: true },
  { key: 'calls.count', label: 'money.report.rollup.calls', riseIsGood: true },
] as const;

function useAccountTools(): ToolClient {
  const api = useApi();
  return useScopedApi(api.session, null).tools;
}

interface Rollup {
  totals: Record<string, MetricResult>;
  clients: { id: string; name: string; figures: Record<string, MetricResult> }[];
  names: Record<string, string>;
  mrr: Money[] | null;
}

export function RollupView({ period, compare = 'previous-period', showRevenue }: { period: Preset; compare?: Compare; showRevenue: boolean }) {
  const { t, prefs } = useApp();
  const api = useApi();
  const tools = useAccountTools();
  const show = useMetricValue();
  const [data, setData] = useState<Rollup | null>(null);
  const [error, setError] = useState<ToolCallError | null>(null);
  const [attempt, setAttempt] = useState(0);
  const clients = api.session.subAccounts;

  useEffect(() => {
    let stopped = false;
    setData(null);
    setError(null);
    const ids = clients.map((c) => c.id);
    const query = (metric: string, clientIds: string[], series: boolean) =>
      tools.call('metrics.query', { metric, period: { preset: period }, timeZone: prefs.timeZone, compare, clientIds, ...(series ? { interval: 'day' } : {}) });
    void (async () => {
      try {
        const [list, revenue, totals, perClient] = await Promise.all([
          tools.call('metrics.list', {}),
          showRevenue ? tools.call('revenue.get', { month: todayIn(prefs.timeZone).slice(0, 7) }) : null,
          Promise.all(ROLLUP_METRICS.map((m) => query(m.key, ids, true))),
          Promise.all(clients.map((c) => Promise.all(ROLLUP_METRICS.map((m) => query(m.key, [c.id], false))))),
        ]);
        if (stopped) return;
        setData({
          names: Object.fromEntries(list.metrics.map((m) => [m.key, m.name])),
          mrr: revenue?.mrr ?? null,
          totals: Object.fromEntries(ROLLUP_METRICS.map((m, i) => [m.key, totals[i] as MetricResult])),
          clients: clients.map((c, k) => ({ id: c.id, name: c.name, figures: Object.fromEntries(ROLLUP_METRICS.map((m, i) => [m.key, perClient[k]?.[i] as MetricResult])) })),
        });
      } catch (caught) {
        if (!stopped) setError(errorOf(caught));
      }
    })();
    return () => {
      stopped = true;
    };
  }, [tools, period, compare, prefs.timeZone, clients, attempt, showRevenue]);

  const exportCsv = () => {
    if (!data) return;
    const header = [t('money.report.client'), ...ROLLUP_METRICS.map((m) => data.names[m.key] ?? t(m.label))];
    const rows = data.clients.map((c) => [c.name, ...ROLLUP_METRICS.map((m) => show(c.figures[m.key]?.total.value ?? null, c.figures[m.key]?.unit ?? 'count', c.figures[m.key]?.total.currency))]);
    const total = [t('money.report.allClients'), ...ROLLUP_METRICS.map((m) => show(data.totals[m.key]?.total.value ?? null, data.totals[m.key]?.unit ?? 'count', data.totals[m.key]?.total.currency))];
    saveBlob(new Blob([stringify([header, ...rows, total])], { type: 'text/csv' }), `agency-rollup-${period}.csv`);
  };

  if (error)
    return (
      <Notice
        tone="danger"
        title={t('money.report.rollupError')}
        description={error.message}
        action={
          <Button size="sm" onClick={() => setAttempt((n) => n + 1)}>
            {t('records.retry')}
          </Button>
        }
        data-testid="rollup-error"
      />
    );
  if (!data)
    return (
      <div className="flex flex-col gap-3" aria-busy="true" data-testid="rollup-loading">
        <div className="grid grid-cols-2 gap-3 lg:grid-cols-5">
          {Array.from({ length: 5 }, (_, i) => (
            <Skeleton key={i} className="h-24 w-full" />
          ))}
        </div>
        <Skeleton className="h-64 w-full" />
      </div>
    );

  const contacts = data.totals['contacts.new'];
  return (
    <div className="flex flex-col gap-4" data-testid="rollup">
      <div className="flex justify-end">
        <Button size="sm" onClick={exportCsv} data-testid="rollup-export">
          <Icon icon={Download} size="sm" />
          {t('money.report.exportCsv')}
        </Button>
      </div>
      <div className="grid grid-cols-2 gap-3 lg:grid-cols-5">
        {ROLLUP_METRICS.map((m) => (
          <MetricStat key={m.key} label={data.names[m.key] ?? t(m.label)} result={data.totals[m.key] ?? null} riseIsGood={m.riseIsGood} testId={`rollup-${m.key}`} />
        ))}
        {data.mrr !== null ? <MrrStat label={t('money.report.mrr')} values={data.mrr} hint={t('money.report.thisMonth')} /> : null}
      </div>
      {contacts ? (
        <Card title={t('money.report.contactsByDay')}>
          <div className="h-64 p-3">
            <SeriesChart result={contacts} caption={t('money.report.contactsByDay')} />
          </div>
        </Card>
      ) : null}
      <Card title={t('money.report.byClient')}>
        <Table data-testid="rollup-table">
          <TableHeader>
            <TableRow>
              <TableHead>{t('money.report.client')}</TableHead>
              {ROLLUP_METRICS.map((m) => (
                <TableHead key={m.key} className="text-end">
                  {data.names[m.key] ?? t(m.label)}
                </TableHead>
              ))}
            </TableRow>
          </TableHeader>
          <TableBody>
            {data.clients.map((c) => (
              <TableRow key={c.id} data-testid={`rollup-row-${c.name}`}>
                <TableCell className="text-body-medium">{c.name}</TableCell>
                {ROLLUP_METRICS.map((m) => {
                  const r = c.figures[m.key];
                  return (
                    <TableCell key={m.key} className="text-end">
                      <Mono>{r ? show(r.total.value, r.unit, r.total.currency) : '—'}</Mono>
                    </TableCell>
                  );
                })}
              </TableRow>
            ))}
            <TableRow>
              <TableCell className="text-body-medium">{t('money.report.allClients')}</TableCell>
              {ROLLUP_METRICS.map((m) => {
                const r = data.totals[m.key];
                return (
                  <TableCell key={m.key} className="text-end">
                    <Mono className="text-body-medium" data-testid={`rollup-total-${m.key}`}>
                      {r ? show(r.total.value, r.unit, r.total.currency) : '—'}
                    </Mono>
                  </TableCell>
                );
              })}
            </TableRow>
          </TableBody>
        </Table>
      </Card>
    </div>
  );
}

function MrrStat({ label, values, hint }: { label: string; values: Money[]; hint: string }) {
  const money = useMoney();
  return (
    <div data-testid="rollup-mrr" className="h-full">
      <Stat className="h-full" label={label} value={values.length ? values.map(money).join(' · ') : money({ amountMicros: 0, currency: 'USD' })} hint={hint} />
    </div>
  );
}

export function AgencyReports({ reportId, onOpen }: { reportId: string | null; onOpen: (id: string | null) => void }) {
  const { t } = useApp();
  const api = useApi();
  return (
    <section className="flex flex-col gap-3" aria-labelledby="agency-reports-title" data-testid="agency-reports">
      <h2 id="agency-reports-title" className="text-title-sm text-text">
        {t('money.reports.agencyTitle')}
      </h2>
      <ApiProvider session={api.session} subAccountId={null}>
        <ReportsView scope="account" reportId={reportId} onOpen={onOpen} />
      </ApiProvider>
    </section>
  );
}
